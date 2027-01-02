use super::registry::EntityIndexData;
use crate::{
    entity::EntityBase,
    world::{
        PendingPairings, UnloadedEntities, World,
        entity_tracker::TrackedEntity,
        natural_spawner::{CountedMob, SpawnState},
        saved_chunk_pos,
    },
};
use pumpkin_world::{chunk_system::ChunkPos, region::RegionMember, tick::order};
use rustc_hash::{FxHashMap, FxHashSet};
use std::sync::{Arc, atomic::Ordering};

impl World {
    pub(in crate::world) fn refresh_spawn_state(
        &self,
        count: impl FnOnce(&[Arc<dyn EntityBase>]) -> SpawnState,
    ) {
        let entities = self.entities.load_full();
        let state = Arc::new(count(&entities));
        let registration = self
            .entity_registration
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let current = self.entities.load();
        if !Arc::ptr_eq(&entities, &current) {
            // Reusing registration counts keeps persistence callbacks outside this lock.
            state.reconcile(self, &self.spawn_state.load(), &entities, &current);
        }
        let previous = self.spawn_state.swap(state);
        drop(registration);
        drop(previous);
    }

    pub(in crate::world) fn track_spawned_entity(
        &self,
        entity: &Arc<dyn EntityBase>,
        spawning: Option<&SpawnState>,
    ) {
        self.track_spawned_entity_with(entity, spawning, &mut None);
    }

    pub(in crate::world) fn track_spawned_entity_with(
        &self,
        entity: &Arc<dyn EntityBase>,
        spawning: Option<&SpawnState>,
        pairings: &mut PendingPairings,
    ) -> bool {
        if !self.register_for_pairing(entity, spawning, |tracked| {
            self.pair_or_defer(tracked, pairings);
        }) {
            return false;
        }
        self.add_pending_riders(entity, pairings);
        true
    }

    pub(in crate::world) fn finish_pairings(&self, pending: PendingPairings) {
        for tracked in pending.into_iter().flatten() {
            self.entity_tracker.pair_registered(&tracked, self);
        }
    }

    fn pair_or_defer(&self, tracked: Option<Arc<TrackedEntity>>, pairings: &mut PendingPairings) {
        if let Some(tracked) = tracked {
            if let Some(pending) = pairings {
                pending.push(tracked);
            } else {
                self.entity_tracker.pair_registered(&tracked, self);
            }
        }
    }

    // Finish registration before a spawn callback can remove or transfer the entity.
    pub(in crate::world) fn register_for_pairing(
        &self,
        entity: &Arc<dyn EntityBase>,
        spawning: Option<&SpawnState>,
        pair: impl FnOnce(Option<Arc<TrackedEntity>>),
    ) -> bool {
        let tracked = self.entity_tracker.register_entity(entity);
        if !self.register_entity(entity, spawning) {
            if let Some(tracked) = tracked {
                self.entity_tracker.cancel_registration(&tracked);
            }
            return false;
        }
        self.record_tick_spawn(entity.get_entity().entity_id);
        pair(tracked);
        true
    }

    pub(in crate::world) fn register_entity(
        &self,
        entity: &Arc<dyn EntityBase>,
        spawning: Option<&SpawnState>,
    ) -> bool {
        let base = entity.get_entity();
        let mob = CountedMob::of(self, entity.as_ref());
        let data = EntityIndexData::of(entity.as_ref());
        let registration = self
            .entity_registration
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if base.is_removed() {
            return false;
        }
        let state = self.spawn_state.load_full();
        state.count_mob(self, base, mob);
        self.regions()
            .add_member(base.region_member(), || base.chunk_pos.load());
        self.entities.push(entity, data, &self.entity_index);
        drop(registration);

        // An overlapping tick may still use the mob caps it started with.
        if let Some(spawning) = spawning
            && !std::ptr::eq(spawning, state.as_ref())
        {
            spawning.count_mob(self, base, mob);
        }
        true
    }

    fn record_tick_spawn(&self, entity_id: i32) {
        if let Some(order) = order::next_entity_order() {
            let mut spawns = self
                .tick_spawns
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            spawns.push((order, entity_id));
            self.has_tick_spawns.store(true, Ordering::Release);
        }
    }

    /// Restores spawn order for this turn without moving entities spawned by other turns.
    pub(in crate::world) fn order_tick_spawns(&self, belongs_to_turn: impl Fn(u64) -> bool) {
        if !self.has_tick_spawns.load(Ordering::Acquire) {
            return;
        }
        let orders: FxHashMap<i32, u64> = {
            let mut spawns = self
                .tick_spawns
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let orders = spawns
                .extract_if(.., |(order, _)| belongs_to_turn(*order))
                .map(|(order, entity_id)| (entity_id, order))
                .collect();
            self.has_tick_spawns
                .store(!spawns.is_empty(), Ordering::Release);
            orders
        };
        if orders.len() < 2 {
            return;
        }
        self.entities.order_spawns(&orders);
    }

    pub(in crate::world) fn register_claimed_entity(
        &self,
        entity: &Arc<dyn EntityBase>,
        before_spawn: impl FnOnce() -> bool,
        pairings: &mut PendingPairings,
    ) -> bool {
        let base_entity = entity.get_entity();
        if base_entity.removed.load(Ordering::Acquire) {
            return false;
        }

        // Keep the UUID reserved until the entity is visible in the index.
        let uuid = base_entity.entity_uuid;
        let Some(pending) = self.entity_index.try_claim_entity_uuid(uuid, || {
            self.entity_index.has_uuid(&self.entities, uuid)
                || self
                    .entity_index
                    .has_player_uuid(&self.players.load_full(), uuid)
        }) else {
            return false;
        };

        if !before_spawn() || base_entity.is_removed() {
            return false;
        }

        self.register_for_pairing(entity, None, |tracked| {
            drop(pending);
            self.pair_or_defer(tracked, pairings);
        })
    }

    pub(crate) fn unregister_entity(&self, entity: &dyn EntityBase) {
        let base = entity.get_entity();
        let registration = self
            .entity_registration
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let removed = self
            .entities
            .remove(std::iter::once(base), &self.entity_index);
        if removed || matches!(base.region_member(), RegionMember::Player(_)) {
            self.regions().remove_member(base.region_member());
        }
        if !removed {
            return;
        }
        let state = self.spawn_state.load_full();
        drop(registration);
        state.remove_entity(self, entity);
    }

    pub(in crate::world) fn detach_entities_for_unload(
        &self,
        chunks: &FxHashSet<ChunkPos>,
    ) -> Option<UnloadedEntities> {
        let _registration = self
            .entity_registration
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entities_to_remove: Vec<_> = self
            .entities
            .load()
            .iter()
            .filter_map(|entity| {
                let pos = saved_chunk_pos(entity.as_ref());
                chunks.contains(&pos).then(|| (pos, entity.clone()))
            })
            .collect();
        if !self
            .generated_spawns
            .can_detach(chunks, &entities_to_remove)
            || !self.entities.remove(
                entities_to_remove
                    .iter()
                    .map(|(_, entity)| entity.get_entity()),
                &self.entity_index,
            )
        {
            return None;
        }

        for (_, entity) in &entities_to_remove {
            self.regions()
                .remove_member(entity.get_entity().region_member());
        }
        Some((entities_to_remove, self.spawn_state.load_full()))
    }
}
