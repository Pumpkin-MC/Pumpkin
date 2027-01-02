use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use arc_swap::{ArcSwap, Guard};
use rustc_hash::FxHashMap;

use crate::entity::EntityBase;

use super::EntityIndex;

pub type EntitySnapshotGuard = Guard<Arc<Vec<Arc<dyn EntityBase>>>>;

const COMPACT_MIN_SLOTS: usize = 256;

#[derive(Default)]
struct LiveEntities {
    slots: Vec<Option<Arc<dyn EntityBase>>>,
    id_to_slot: FxHashMap<i32, usize>,
    live_count: usize,
    tombstones: usize,
}

impl LiveEntities {
    fn snapshot_vec(&mut self) -> Vec<Arc<dyn EntityBase>> {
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
    snapshot: ArcSwap<Vec<Arc<dyn EntityBase>>>,
    live_gen: AtomicU64,
    /// Monotonically incremented on structural mutations (stores, pushes, reorders, and removals
    /// of entities not already marked `removed`), avoiding torn-read ABA in explosion caches.
    structural_gen: AtomicU64,
    snapshot_gen: AtomicU64,
    tombstones_count: AtomicUsize,
}

impl EntityRegistry {
    #[inline]
    pub(crate) fn live_gen(&self) -> u64 {
        self.live_gen.load(Ordering::Acquire)
    }

    #[inline]
    pub(crate) fn structural_gen(&self) -> u64 {
        self.structural_gen.load(Ordering::Acquire)
    }

    /// Returns `(live_gen, snapshot_guard)` without rebuilding when tombstones are present; when
    /// there are no tombstones, refreshes the lazy snapshot once so subsequent collision queries
    /// avoid per-entity `Weak::upgrade` and snapshot `Arc` refcount traffic.
    #[inline]
    pub(crate) fn load_guard_if_no_tombstones(&self) -> Option<(u64, EntitySnapshotGuard)> {
        if self.tombstones_count.load(Ordering::Acquire) != 0 {
            return None;
        }
        let snap = self.load();
        let snap_gen = self.snapshot_gen.load(Ordering::Acquire);
        (self.tombstones_count.load(Ordering::Acquire) == 0
            && self.live_gen.load(Ordering::Acquire) == snap_gen
            && Arc::ptr_eq(&self.snapshot.load(), &snap))
        .then_some((snap_gen, snap))
    }

    /// Returns whether `snapshot` is still the current live entity list without forcing a
    /// snapshot rebuild when entities have been added or removed.
    #[inline]
    #[expect(
        clippy::rc_buffer,
        reason = "matches EntityRegistry::snapshot's Arc<Vec<_>> type for Arc::ptr_eq"
    )]
    pub(crate) fn is_snapshot_current(&self, snapshot: &Arc<Vec<Arc<dyn EntityBase>>>) -> bool {
        self.snapshot_gen.load(Ordering::Acquire) == self.live_gen.load(Ordering::Acquire)
            && Arc::ptr_eq(&self.snapshot.load(), snapshot)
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
        self.tombstones_count
            .store(live.tombstones, Ordering::Release);
        self.snapshot.store(Arc::new(vec));
        self.snapshot_gen.store(generation, Ordering::Release);
    }

    #[inline]
    pub fn load(&self) -> Guard<Arc<Vec<Arc<dyn EntityBase>>>> {
        if self.snapshot_gen.load(Ordering::Acquire) != self.live_gen.load(Ordering::Acquire) {
            self.refresh_snapshot();
        }
        self.snapshot.load()
    }

    #[inline]
    pub fn load_full(&self) -> Arc<Vec<Arc<dyn EntityBase>>> {
        if self.snapshot_gen.load(Ordering::Acquire) != self.live_gen.load(Ordering::Acquire) {
            self.refresh_snapshot();
        }
        self.snapshot.load_full()
    }

    /// Replaces the entire registry (primarily used by tests).
    pub fn store(&self, entities: Arc<Vec<Arc<dyn EntityBase>>>) {
        let mut live = self
            .live
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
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
        self.tombstones_count.store(0, Ordering::Release);
        let next_gen = self.live_gen.fetch_add(1, Ordering::AcqRel) + 1;
        self.structural_gen.fetch_add(1, Ordering::AcqRel);
        self.snapshot.store(entities);
        self.snapshot_gen.store(next_gen, Ordering::Release);
    }

    /// Appends `entity` in O(1) and updates `index` incrementally under the registry lock.
    pub(crate) fn push(&self, entity: &Arc<dyn EntityBase>, index: &EntityIndex) {
        let (is_listener, sub_parts) = EntityIndex::extract_push_meta(entity.as_ref());
        let mut live = self
            .live
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let slot = live.slots.len();
        live.id_to_slot.insert(entity.get_entity().entity_id, slot);
        live.slots.push(Some(entity.clone()));
        live.live_count += 1;
        let prev_gen = self.live_gen.fetch_add(1, Ordering::AcqRel);
        let prev_structural_gen = self.structural_gen.fetch_add(1, Ordering::AcqRel);
        index.on_registry_push(
            prev_gen,
            prev_gen + 1,
            prev_structural_gen,
            prev_structural_gen + 1,
            entity,
            is_listener,
            sub_parts,
        );
    }

    /// Tombstones the slot in O(1). Index cleanup also visits the affected buckets.
    pub(crate) fn remove_by_id(&self, entity_id: i32, index: &EntityIndex) -> bool {
        let mut live = self
            .live
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(slot) = live.id_to_slot.remove(&entity_id) else {
            return false;
        };
        let Some(removed) = live.slots[slot].take() else {
            return false;
        };
        live.live_count -= 1;
        live.tombstones += 1;
        self.tombstones_count
            .store(live.tombstones, Ordering::Release);
        if !removed.get_entity().is_removed() {
            self.structural_gen.fetch_add(1, Ordering::AcqRel);
        }
        let prev_gen = self.live_gen.fetch_add(1, Ordering::AcqRel);
        index.on_registry_remove_batch(prev_gen, prev_gen + 1, &[removed]);
        true
    }

    pub(crate) fn remove_ids(&self, ids: impl Iterator<Item = i32>, index: &EntityIndex) {
        let mut live = self
            .live
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut removed = Vec::new();
        for id in ids {
            if let Some(slot) = live.id_to_slot.remove(&id)
                && let Some(entity) = live.slots[slot].take()
            {
                live.live_count -= 1;
                live.tombstones += 1;
                removed.push(entity);
            }
        }
        if !removed.is_empty() {
            self.tombstones_count
                .store(live.tombstones, Ordering::Release);
            self.structural_gen.fetch_add(1, Ordering::AcqRel);
            let prev_gen = self.live_gen.fetch_add(1, Ordering::AcqRel);
            if removed.len() <= 32 {
                index.on_registry_remove_batch(prev_gen, prev_gen + 1, &removed);
            }
        }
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
            self.structural_gen.fetch_add(1, Ordering::AcqRel);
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
        index.rebuild_from_iter(generation, live.slots.iter().flatten());
    }
}
