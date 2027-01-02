use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};

use arc_swap::{ArcSwap, Guard};
use rustc_hash::FxHashMap;

use crate::entity::{Entity, EntityBase, mob::has_game_event_listener};

use super::EntityIndex;

pub(super) const COMPACT_MIN_SLOTS: usize = 256;

pub(in crate::world) type EntitySnapshot = Vec<Arc<dyn EntityBase>>;

// Listener and body part callbacks may query the world. Run them before taking the registry lock.
pub(super) struct EntityIndexData {
    pub(super) listens: bool,
    pub(super) parts: Vec<Weak<dyn EntityBase>>,
}

impl EntityIndexData {
    pub(super) fn of(entity: &dyn EntityBase) -> Option<Self> {
        let mob = entity.get_mob()?;
        let listens = has_game_event_listener(mob);
        let mut parts = Vec::new();
        mob.collect_sub_entities(&mut parts);
        (listens || !parts.is_empty()).then_some(Self { listens, parts })
    }
}

#[derive(Default)]
pub(super) struct LiveEntities {
    index_data: FxHashMap<i32, EntityIndexData>,
    slots: Vec<Option<Arc<dyn EntityBase>>>,
    id_to_slot: FxHashMap<i32, usize>,
    live_count: usize,
    tombstones: usize,
}

impl LiveEntities {
    pub(super) fn indexed(
        &self,
    ) -> impl Iterator<Item = (&Arc<dyn EntityBase>, Option<&EntityIndexData>)> {
        self.slots
            .iter()
            .flatten()
            .map(|entity| (entity, self.index_data.get(&entity.get_entity().entity_id)))
    }

    fn contains(&self, entity: &Entity) -> bool {
        self.id_to_slot
            .get(&entity.entity_id)
            .and_then(|&slot| self.slots[slot].as_ref())
            .is_some_and(|current| current.get_entity().instance_id == entity.instance_id)
    }

    fn snapshot_vec(&mut self) -> EntitySnapshot {
        let mut out = Vec::with_capacity(self.live_count);
        for entity in self.slots.iter().flatten() {
            out.push(entity.clone());
        }
        if self.slots.len() >= COMPACT_MIN_SLOTS && self.tombstones * 2 >= self.slots.len() {
            self.slots.clear();
            self.id_to_slot.clear();
            for (slot, entity) in out.iter().enumerate() {
                self.id_to_slot.insert(entity.get_entity().entity_id, slot);
                self.slots.push(Some(entity.clone()));
            }
            self.tombstones = 0;
        }
        out
    }
}

/// Non-player entity registry with lazy `ArcSwap` snapshots.
///
/// Lock order: `EntityRegistry::live` -> `EntityIndex::inner`. Never acquire `live`
/// while holding `EntityIndex::inner`.
#[derive(Default)]
pub struct EntityRegistry {
    live: Mutex<LiveEntities>,
    snapshot: ArcSwap<EntitySnapshot>,
    live_gen: AtomicU64,
    snapshot_gen: AtomicU64,
}

impl EntityRegistry {
    #[inline]
    pub(crate) fn live_gen(&self) -> u64 {
        self.live_gen.load(Ordering::Acquire)
    }

    fn refresh_snapshot(&self) {
        let mut live = self
            .live
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let generation = self.live_gen.load(Ordering::Acquire);
        if self.snapshot_gen.load(Ordering::Acquire) == generation {
            return;
        }
        let vec = live.snapshot_vec();
        self.snapshot.store(Arc::new(vec));
        self.snapshot_gen.store(generation, Ordering::Release);
    }

    #[inline]
    pub fn load(&self) -> Guard<Arc<EntitySnapshot>> {
        if self.snapshot_gen.load(Ordering::Acquire) != self.live_gen.load(Ordering::Acquire) {
            self.refresh_snapshot();
        }
        self.snapshot.load()
    }

    #[inline]
    pub fn load_full(&self) -> Arc<EntitySnapshot> {
        if self.snapshot_gen.load(Ordering::Acquire) != self.live_gen.load(Ordering::Acquire) {
            self.refresh_snapshot();
        }
        self.snapshot.load_full()
    }

    /// Replaces the entire registry (primarily used by tests).
    pub fn store(&self, entities: Arc<EntitySnapshot>) {
        let index_data = entities
            .iter()
            .filter_map(|entity| {
                EntityIndexData::of(entity.as_ref())
                    .map(|data| (entity.get_entity().entity_id, data))
            })
            .collect();
        let mut live = self
            .live
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        live.index_data = index_data;
        live.slots.clear();
        live.id_to_slot.clear();
        live.slots.reserve(entities.len());
        live.id_to_slot.reserve(entities.len());
        for (slot, entity) in entities.iter().enumerate() {
            live.id_to_slot.insert(entity.get_entity().entity_id, slot);
            live.slots.push(Some(entity.clone()));
        }
        live.live_count = entities.len();
        live.tombstones = 0;
        let next_gen = self.live_gen.fetch_add(1, Ordering::AcqRel) + 1;
        self.snapshot.store(entities);
        self.snapshot_gen.store(next_gen, Ordering::Release);
    }

    /// Appends `entity` in O(1) and updates `index` incrementally under the registry lock.
    pub(super) fn push(
        &self,
        entity: &Arc<dyn EntityBase>,
        data: Option<EntityIndexData>,
        index: &EntityIndex,
    ) {
        let mut live = self
            .live
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let slot = live.slots.len();
        let id = entity.get_entity().entity_id;
        live.id_to_slot.insert(id, slot);
        live.slots.push(Some(entity.clone()));
        live.live_count += 1;
        let prev_gen = self.live_gen.fetch_add(1, Ordering::AcqRel);
        index.on_registry_push(prev_gen, prev_gen + 1, entity, data.as_ref());
        if let Some(data) = data {
            live.index_data.insert(id, data);
        }
    }

    // Check the entire group first. A replacement can reuse both the entity ID and UUID.
    pub(super) fn remove<'a>(
        &self,
        entities: impl ExactSizeIterator<Item = &'a Entity> + Clone,
        index: &EntityIndex,
    ) -> bool {
        if entities.len() == 0 {
            return true;
        }
        let mut live = self
            .live
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !entities.clone().all(|entity| live.contains(entity)) {
            return false;
        }
        for entity in entities.clone() {
            let id = entity.entity_id;
            if let Some(slot) = live.id_to_slot.remove(&id) {
                live.slots[slot] = None;
                live.index_data.remove(&id);
                live.live_count -= 1;
                live.tombstones += 1;
            }
        }
        let prev_gen = self.live_gen.fetch_add(1, Ordering::AcqRel);
        if entities.len() <= 32 {
            index.on_registry_remove_batch(prev_gen, prev_gen + 1, entities, &live);
        }
        true
    }

    /// Other regions may still be spawning. Only reorder this turn's live slots.
    pub(crate) fn order_spawns(&self, orders: &FxHashMap<i32, u64>) {
        let mut live = self
            .live
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut slots = Vec::with_capacity(orders.len());
        let mut spawned = Vec::with_capacity(orders.len());
        for (&id, &order) in orders {
            if let Some(&slot) = live.id_to_slot.get(&id)
                && let Some(entity) = live.slots[slot].take()
            {
                slots.push(slot);
                spawned.push((order, slot, entity));
            }
        }
        slots.sort_unstable();
        spawned.sort_unstable_by_key(|&(order, slot, _)| (order, slot));
        let mut changed = false;
        for (slot, (_, previous, entity)) in slots.into_iter().zip(spawned) {
            if slot != previous {
                changed = true;
                live.id_to_slot.insert(entity.get_entity().entity_id, slot);
            }
            live.slots[slot] = Some(entity);
        }
        if changed {
            self.live_gen.fetch_add(1, Ordering::AcqRel);
        }
    }

    /// Synchronizes `index` against the live entity list while holding `live`.
    pub(crate) fn sync_index(&self, index: &EntityIndex) {
        let live = self
            .live
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let generation = self.live_gen.load(Ordering::Acquire);
        index.rebuild(generation, &live);
    }
}
