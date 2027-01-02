//! A teleport can change which region runs an entity's tick. Its original cell
//! still determines whether it belongs to the deferred part of a split tick.

use std::sync::{
    Arc, OnceLock, Weak,
    atomic::{AtomicBool, Ordering},
};

use pumpkin_world::{chunk_system::ChunkPos, tick::ActiveChunks};
use rustc_hash::{FxBuildHasher, FxHashMap, FxHashSet};

use super::{EntityBase, TickingChunks, World};

use crate::world::entities::EntitySnapshot;

struct EntityOrigin {
    instance_id: u64,
    chunk: ChunkPos,
    ticked: AtomicBool,
}

impl EntityOrigin {
    fn new(entity: &crate::entity::Entity) -> Self {
        Self {
            instance_id: entity.instance_id,
            chunk: entity.chunk_pos.load(),
            ticked: AtomicBool::new(false),
        }
    }
}

pub(in crate::world) struct EntitySelection {
    initial: Weak<EntitySnapshot>,
    pending: FxHashSet<i32>,
    origins: FxHashMap<i32, EntityOrigin>,
    arrivals: OnceLock<FxHashMap<i32, EntityOrigin>>,
    area: OnceLock<Arc<ActiveChunks>>,
}

impl EntitySelection {
    pub(super) fn capture(world: &World, pending: FxHashSet<i32>) -> Self {
        let entities = world.entities.load();
        let mut origins = FxHashMap::with_capacity_and_hasher(entities.len(), FxBuildHasher);
        for entity in entities.iter() {
            let base = entity.get_entity();
            if !pending.contains(&base.entity_id) {
                origins.insert(base.entity_id, EntityOrigin::new(base));
            }
        }
        Self {
            initial: Arc::downgrade(&entities),
            pending,
            origins,
            arrivals: OnceLock::new(),
            area: OnceLock::new(),
        }
    }

    // All parts of a split tick must include the same arrivals.
    pub(super) fn pin_arrivals(&self, entities: &Arc<EntitySnapshot>) {
        self.arrivals.get_or_init(|| {
            let mut added = FxHashMap::default();
            if self.initial.as_ptr() != Arc::as_ptr(entities) {
                for entity in entities.iter() {
                    let base = entity.get_entity();
                    if !self.origins.contains_key(&base.entity_id)
                        && !self.pending.contains(&base.entity_id)
                    {
                        added.insert(base.entity_id, EntityOrigin::new(base));
                    }
                }
            }
            added
        });
    }

    pub(super) fn arrivals(&self, world: &World) -> impl Iterator<Item = (i32, ChunkPos)> + '_ {
        self.pin_arrivals(&world.entities.load());
        self.arrivals
            .get()
            .into_iter()
            .flatten()
            .map(|(&id, origin)| (id, origin.chunk))
    }

    pub(super) fn origins(&self) -> impl Iterator<Item = (i32, ChunkPos)> + '_ {
        self.origins.iter().map(|(&id, origin)| (id, origin.chunk))
    }

    fn origin(&self, entity: &Arc<dyn EntityBase>) -> Option<&EntityOrigin> {
        let base = entity.get_entity();
        let id = base.entity_id;
        let origin = self
            .origins
            .get(&id)
            .or_else(|| self.arrivals.get()?.get(&id))?;
        (origin.instance_id == base.instance_id).then_some(origin)
    }

    // Claim the tick only when it runs. A rider may dismount during its vehicle's turn.
    pub(in crate::world) fn claim(&self, entity: &Arc<dyn EntityBase>) -> bool {
        self.origin(entity)
            .is_some_and(|origin| !origin.ticked.swap(true, Ordering::Relaxed))
    }

    pub(super) fn ticked(&self, entity: &Arc<dyn EntityBase>) -> bool {
        self.origin(entity)
            .is_some_and(|origin| origin.ticked.load(Ordering::Relaxed))
    }

    // The packet barrier publishes the simulation area after movement.
    pub(super) fn pin_area(&self, world: &World) -> &Arc<ActiveChunks> {
        self.area.get_or_init(|| {
            world
                .active_chunks
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
        })
    }

    pub(super) fn chunks(
        self: &Arc<Self>,
        world: &World,
        deferred: &super::DeferredRegions,
    ) -> TickingChunks {
        TickingChunks {
            area: self.pin_area(world).clone(),
            deferred: Some(Arc::new(deferred.clone())),
            entities: Some(self.clone()),
        }
    }
}

impl TickingChunks {
    pub(in crate::world) fn has_separate_turn(&self, entity: &Arc<dyn EntityBase>) -> bool {
        self.entities
            .as_ref()
            .and_then(|selection| selection.origin(entity))
            .is_some_and(|origin| self.area.contains(&origin.chunk) && !self.includes(origin.chunk))
    }

    /// Select by the original instance so a replacement cannot inherit a tick by reusing an ID.
    pub(in crate::world) fn selected_chunk(
        &self,
        entity: &Arc<dyn EntityBase>,
        chunk: ChunkPos,
    ) -> Option<ChunkPos> {
        let Some(deferred) = &self.deferred else {
            return Some(chunk);
        };
        let base = entity.get_entity();
        if entity.get_player().is_some() {
            return (!deferred.contains_player(base.entity_id, chunk)).then_some(chunk);
        }
        let origin = if let Some(selection) = &self.entities {
            selection.origin(entity)?.chunk
        } else {
            chunk
        };
        (!deferred.contains_chunk(origin)).then_some(origin)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::{Entity, ai::test_support};
    use pumpkin_data::entity::EntityType;
    use pumpkin_util::math::vector3::Vector3;

    #[tokio::test]
    async fn an_entity_cannot_inherit_a_tick_by_reusing_an_id()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = test_support::world(&folder);
        let original: Arc<dyn EntityBase> = Arc::new(Entity::new(
            world.clone(),
            Vector3::new(8., 64., 8.),
            &EntityType::COW,
        ));
        let base = original.get_entity();
        assert!(world.add_entity_silent(original.clone()));
        let selection = EntitySelection::capture(&world, FxHashSet::default());
        world.remove_entity(original.as_ref());
        let replacement: Arc<dyn EntityBase> = Arc::new(Entity::from_uuid_with_id(
            base.entity_id,
            base.entity_uuid,
            world.clone(),
            base.pos.load(),
            &EntityType::COW,
        ));
        assert!(world.add_entity_silent(replacement.clone()));
        selection.pin_arrivals(&world.entities.load());
        assert!(!selection.claim(&replacement));
        let next = EntitySelection::capture(&world, FxHashSet::default());
        assert!(next.claim(&replacement));
        assert!(!next.claim(&replacement));
        world.level.shutdown().await;
        Ok(())
    }
}
