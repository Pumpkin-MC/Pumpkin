use std::sync::{
    Arc, Mutex, PoisonError, RwLock, Weak,
    atomic::{AtomicU64, AtomicUsize, Ordering},
};

use arc_swap::ArcSwapOption;
use pumpkin_data::entity::EntityType;
use pumpkin_util::math::boundingbox::BoundingBox;
use rustc_hash::{FxHashMap, FxHashSet};
use uuid::Uuid;

use crate::entity::EntityBase;
use crate::entity::mob::has_game_event_listener;
use crate::entity::player::Player;
use crossbeam::atomic::AtomicCell;

type Registry = Vec<Arc<dyn EntityBase>>;
type PlayerRegistry = Vec<Arc<Player>>;
type Cell = [i32; 3];

type RemovedBatch = (u64, u64, Vec<(i32, Uuid)>);

const CELL_SIZE: f64 = 4.0;
// This limits index allocation, not entity size or query coverage.
const MAX_ENTITY_CELLS: u64 = 64;
const STORE_COMPACT_MIN_SLOTS: usize = 256;

#[derive(Default)]
struct EntityStoreInner {
    /// Live entities in exact insertion order; removed entries are tombstoned as `None`.
    entries: Vec<Option<Arc<dyn EntityBase>>>,
    live_count: usize,
    by_id: FxHashMap<i32, usize>,
    by_uuid: FxHashMap<Uuid, usize>,
}

impl EntityStoreInner {
    fn push(&mut self, entity: Arc<dyn EntityBase>) {
        let slot = self.entries.len();
        let base = entity.get_entity();
        self.by_id.insert(base.entity_id, slot);
        self.by_uuid.entry(base.entity_uuid).or_insert(slot);
        self.entries.push(Some(entity));
        self.live_count += 1;
    }

    fn remove_slot(&mut self, slot: usize) -> Option<(i32, Uuid)> {
        let entity = self.entries[slot].take()?;
        let base = entity.get_entity();
        let id = base.entity_id;
        let uuid = base.entity_uuid;
        if self.by_id.get(&id) == Some(&slot) {
            self.by_id.remove(&id);
        }
        if self.by_uuid.get(&uuid) == Some(&slot) {
            self.by_uuid.remove(&uuid);
        }
        self.live_count = self.live_count.saturating_sub(1);
        Some((id, uuid))
    }

    fn compact(&mut self) {
        self.entries.retain(Option::is_some);
        self.by_id.clear();
        self.by_uuid.clear();
        for (slot, entry) in self.entries.iter().enumerate() {
            if let Some(entity) = entry {
                let base = entity.get_entity();
                self.by_id.insert(base.entity_id, slot);
                self.by_uuid.entry(base.entity_uuid).or_insert(slot);
            }
        }
        self.live_count = self.entries.len();
    }

    fn maybe_compact(&mut self) {
        if self.live_count == 0 {
            self.entries.clear();
            self.by_id.clear();
            self.by_uuid.clear();
        } else if self.entries.len() >= STORE_COMPACT_MIN_SLOTS
            && self.live_count * 2 <= self.entries.len()
        {
            self.compact();
        }
    }
}

/// Ordered, O(1)-amortised live non-player entity store.
///
/// Spawns and removals mutate the slot-indexed backing list in O(1) amortised time
/// without copying the entity list or bumping other entities' `Arc` refcounts.
/// Full-list readers (`load` / `load_full`) get a lazily refreshed `Arc<Vec<_>>`
/// snapshot that is dropped immediately on the next mutation (so unloaded entities
/// are never pinned), while `EntityIndex` synchronises via `generation` without
/// materialising a snapshot.
pub struct EntityStore {
    inner: Mutex<EntityStoreInner>,
    generation: AtomicU64,
    live_count: AtomicUsize,
    snapshot: ArcSwapOption<Registry>,
}

impl Default for EntityStore {
    fn default() -> Self {
        Self::new()
    }
}

impl EntityStore {
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(EntityStoreInner::default()),
            generation: AtomicU64::new(0),
            live_count: AtomicUsize::new(0),
            snapshot: ArcSwapOption::new(Some(Arc::new(Vec::new()))),
        }
    }

    #[inline]
    pub(crate) fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    #[inline]
    #[must_use]
    pub fn len(&self) -> usize {
        self.live_count.load(Ordering::Relaxed)
    }

    #[inline]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Returns a contiguous snapshot of live entities in exact insertion order.
    #[must_use]
    pub fn load_full(&self) -> Arc<Registry> {
        if let Some(cached) = self.snapshot.load_full() {
            return cached;
        }
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(cached) = self.snapshot.load_full() {
            return cached;
        }
        let mut live = Vec::with_capacity(inner.live_count);
        for entity in inner.entries.iter().flatten() {
            live.push(Arc::clone(entity));
        }
        let arc = Arc::new(live);
        self.snapshot.store(Some(Arc::clone(&arc)));
        arc
    }

    /// Alias of [`Self::load_full`] matching the `ArcSwap` reader API.
    #[inline]
    #[must_use]
    pub fn load(&self) -> Arc<Registry> {
        self.load_full()
    }

    /// Replaces the entire entity list (primarily used by unit tests).
    pub fn store(&self, entities: Arc<Registry>) {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.entries.clear();
        inner.by_id.clear();
        inner.by_uuid.clear();
        inner.live_count = 0;
        inner.entries.reserve(entities.len());
        for entity in entities.iter() {
            inner.push(Arc::clone(entity));
        }
        self.live_count.store(inner.live_count, Ordering::Relaxed);
        self.snapshot.store(Some(entities));
        let next = self.generation.load(Ordering::Relaxed).wrapping_add(1);
        self.generation.store(next, Ordering::Release);
    }

    #[inline]
    fn finish_mutation(&self, inner: &EntityStoreInner) -> (u64, u64) {
        self.live_count.store(inner.live_count, Ordering::Relaxed);
        // Drop any cached snapshot immediately so removed or unloaded entities are
        // never kept alive past their removal. Subsequent mutations before the next
        // `load()` see `None` and skip the swap.
        if self.snapshot.load().is_some() {
            self.snapshot.store(None);
        }
        let prev = self.generation.load(Ordering::Relaxed);
        let next = prev.wrapping_add(1);
        self.generation.store(next, Ordering::Release);
        (prev, next)
    }

    pub(crate) fn push(&self, entity: Arc<dyn EntityBase>) -> (u64, u64) {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.push(entity);
        self.finish_mutation(&inner)
    }

    pub(crate) fn push_if_uuid_absent(&self, entity: Arc<dyn EntityBase>) -> Option<(u64, u64)> {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let uuid = entity.get_entity().entity_uuid;
        if let Some(&slot) = inner.by_uuid.get(&uuid) {
            if inner.entries[slot]
                .as_ref()
                .is_some_and(|existing| !existing.get_entity().is_removed())
            {
                return None;
            }
            // Existing entry is already marked removed; allow the new live owner.
            inner.by_uuid.remove(&uuid);
        }
        inner.push(entity);
        Some(self.finish_mutation(&inner))
    }

    pub(crate) fn remove(&self, entity_id: i32, entity_uuid: Uuid) -> Option<(u64, u64)> {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let slot = inner
            .by_id
            .get(&entity_id)
            .copied()
            .or_else(|| inner.by_uuid.get(&entity_uuid).copied())?;
        inner.remove_slot(slot)?;
        inner.maybe_compact();
        Some(self.finish_mutation(&inner))
    }

    pub(crate) fn remove_many_by_id(&self, ids: &FxHashSet<i32>) -> Option<RemovedBatch> {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let mut removed = Vec::with_capacity(ids.len());
        for &id in ids {
            if let Some(&slot) = inner.by_id.get(&id)
                && let Some(pair) = inner.remove_slot(slot)
            {
                removed.push(pair);
            }
        }
        if removed.is_empty() {
            return None;
        }
        inner.maybe_compact();
        let (prev, next) = self.finish_mutation(&inner);
        Some((prev, next, removed))
    }

    pub(crate) fn extend(
        &self,
        entities: impl IntoIterator<Item = Arc<dyn EntityBase>>,
    ) -> Option<(u64, u64)> {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let before = inner.live_count;
        for entity in entities {
            inner.push(entity);
        }
        if inner.live_count == before {
            return None;
        }
        Some(self.finish_mutation(&inner))
    }

    pub(crate) fn retain_and_collect(
        &self,
        mut keep: impl FnMut(&Arc<dyn EntityBase>) -> bool,
    ) -> Vec<Arc<dyn EntityBase>> {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let mut removed = Vec::new();
        for slot in 0..inner.entries.len() {
            let should_remove = inner.entries[slot]
                .as_ref()
                .is_some_and(|entity| !keep(entity));
            if should_remove && let Some(entity) = inner.entries[slot].take() {
                let base = entity.get_entity();
                if inner.by_id.get(&base.entity_id) == Some(&slot) {
                    inner.by_id.remove(&base.entity_id);
                }
                if inner.by_uuid.get(&base.entity_uuid) == Some(&slot) {
                    inner.by_uuid.remove(&base.entity_uuid);
                }
                inner.live_count = inner.live_count.saturating_sub(1);
                removed.push(entity);
            }
        }
        if !removed.is_empty() {
            inner.maybe_compact();
            self.finish_mutation(&inner);
        }
        removed
    }

    /// Moves entities in `rank` to the tail in ascending rank order, preserving the
    /// relative order of all other entities. Skips work if already ordered.
    pub(crate) fn order_spawns(&self, rank: &FxHashMap<i32, usize>) {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let mut last_rank: Option<usize> = None;
        let mut already_ordered = true;
        for entity in inner.entries.iter().flatten() {
            let id = entity.get_entity().entity_id;
            match (last_rank, rank.get(&id).copied()) {
                (None, None) => {}
                (None, Some(r)) => last_rank = Some(r),
                (Some(_), None) => {
                    already_ordered = false;
                    break;
                }
                (Some(prev), Some(r)) => {
                    if r < prev {
                        already_ordered = false;
                        break;
                    }
                    last_rank = Some(r);
                }
            }
        }
        if already_ordered {
            return;
        }
        let mut kept = Vec::with_capacity(inner.live_count);
        let mut spawned = Vec::with_capacity(rank.len());
        for entity in inner.entries.drain(..).flatten() {
            if rank.contains_key(&entity.get_entity().entity_id) {
                spawned.push(entity);
            } else {
                kept.push(entity);
            }
        }
        spawned.sort_by_key(|entity| rank[&entity.get_entity().entity_id]);
        kept.append(&mut spawned);
        inner.by_id.clear();
        inner.by_uuid.clear();
        inner.live_count = 0;
        for entity in kept {
            inner.push(entity);
        }
        self.finish_mutation(&inner);
    }

    #[must_use]
    pub(crate) fn contains_live_uuid(&self, uuid: Uuid) -> bool {
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.by_uuid.get(&uuid).is_some_and(|&slot| {
            inner.entries[slot]
                .as_ref()
                .is_some_and(|entity| !entity.get_entity().is_removed())
        })
    }

    pub(crate) fn for_each_live_with_generation(
        &self,
        mut f: impl FnMut(&Arc<dyn EntityBase>),
    ) -> u64 {
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let generation = self.generation.load(Ordering::Relaxed);
        for entity in inner.entries.iter().flatten() {
            if !entity.get_entity().is_removed() {
                f(entity);
            }
        }
        generation
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct CellRange {
    min: Cell,
    max: Cell,
}

impl CellRange {
    fn of(area: &BoundingBox) -> Option<Self> {
        let min = [area.min.x, area.min.y, area.min.z];
        let max = [area.max.x, area.max.y, area.max.z];
        if min
            .iter()
            .zip(max)
            .any(|(min, max)| !min.is_finite() || !max.is_finite() || *min > max)
        {
            return None;
        }
        Some(Self {
            min: min.map(|n| (n / CELL_SIZE).floor() as i32),
            max: max.map(|n| (n / CELL_SIZE).floor() as i32),
        })
    }

    fn count(self) -> u64 {
        self.min
            .into_iter()
            .zip(self.max)
            .fold(1u64, |count, (min, max)| {
                count.saturating_mul((i64::from(max) - i64::from(min) + 1) as u64)
            })
    }

    fn cells(self) -> impl Iterator<Item = Cell> {
        (self.min[0]..=self.max[0]).flat_map(move |x| {
            (self.min[1]..=self.max[1])
                .flat_map(move |y| (self.min[2]..=self.max[2]).map(move |z| [x, y, z]))
        })
    }

    fn contains(self, cell: Cell) -> bool {
        (0..3).all(|axis| self.min[axis] <= cell[axis] && cell[axis] <= self.max[axis])
    }
}

#[derive(Default)]
struct Index {
    generation: u64,
    entries: Vec<Option<Weak<dyn EntityBase>>>,
    live_count: usize,
    slots: FxHashMap<i32, usize>,
    uuids: FxHashMap<Uuid, usize>,
    ranges: Vec<Option<CellRange>>,
    /// Copy of each entity's bounds, so exact tests skip the entity itself.
    bounds: Vec<AtomicCell<BoundingBox>>,
    types: Vec<&'static EntityType>,
    /// Mobs with game event listeners, in list order.
    listeners: Vec<usize>,
    cells: FxHashMap<Cell, Vec<usize>>,
    oversized: Vec<usize>,
}

impl Index {
    fn get(&self, slot: usize) -> Option<Arc<dyn EntityBase>> {
        self.entries[slot].as_ref().and_then(Weak::upgrade)
    }

    fn is_live(&self, slot: usize) -> bool {
        self.entries[slot]
            .as_ref()
            .is_some_and(|weak| weak.strong_count() > 0)
    }

    fn rebuild_from(&mut self, store: &EntityStore) {
        self.entries.clear();
        self.live_count = 0;
        self.slots.clear();
        self.uuids.clear();
        self.ranges.clear();
        self.cells.clear();
        self.oversized.clear();
        self.types.clear();
        self.bounds.clear();
        self.listeners.clear();
        self.generation = store.for_each_live_with_generation(|registered| {
            self.push_entity(registered);
        });
    }

    fn entity_range(area: &BoundingBox) -> Option<CellRange> {
        CellRange::of(area).filter(|range| range.count() <= MAX_ENTITY_CELLS)
    }

    fn insert(&mut self, slot: usize, range: Option<CellRange>) {
        if let Some(range) = range {
            for cell in range.cells() {
                self.cells.entry(cell).or_default().push(slot);
            }
        } else {
            self.oversized.push(slot);
        }
    }

    fn update(&mut self, entity_id: i32, area: &BoundingBox) {
        let Some(&slot) = self.slots.get(&entity_id) else {
            return;
        };
        self.bounds[slot].store(*area);
        let next = Self::entity_range(area);
        let previous = self.ranges[slot];
        if previous == next {
            return;
        }
        if let Some(previous) = previous {
            for cell in previous.cells() {
                if let std::collections::hash_map::Entry::Occupied(mut entry) =
                    self.cells.entry(cell)
                {
                    entry.get_mut().retain(|member| *member != slot);
                    if entry.get().is_empty() {
                        entry.remove();
                    }
                }
            }
        } else {
            self.oversized.retain(|member| *member != slot);
        }
        self.ranges[slot] = next;
        self.insert(slot, next);
    }

    fn intersects(&self, slot: usize, area: &BoundingBox) -> bool {
        area.intersects(&self.bounds[slot].load())
    }

    /// Slots in registry order whose type passes `matches` and whose cells touch `area`.
    fn candidates(
        &self,
        area: &BoundingBox,
        matches: impl Fn(&'static EntityType) -> bool,
    ) -> Vec<usize> {
        let matches = |slot: &usize| matches(self.types[*slot]);
        let Some(range) = CellRange::of(area) else {
            return (0..self.types.len()).filter(matches).collect();
        };
        let mut slots: Vec<usize> = self.oversized.iter().copied().filter(matches).collect();
        if range.count() <= self.cells.len() as u64 {
            for cell in range.cells() {
                if let Some(members) = self.cells.get(&cell) {
                    slots.extend(members.iter().copied().filter(matches));
                }
            }
        } else {
            for (&cell, members) in &self.cells {
                if range.contains(cell) {
                    slots.extend(members.iter().copied().filter(matches));
                }
            }
        }
        // Keep the registry order, including entities spanning several cells.
        slots.sort_unstable();
        slots.dedup();
        slots
    }
}

#[derive(Default)]
struct PlayerIndex {
    registry: Weak<PlayerRegistry>,
    slots: FxHashMap<i32, usize>,
    uuids: FxHashMap<Uuid, usize>,
    ranges: Vec<Option<CellRange>>,
    bounds: Vec<AtomicCell<BoundingBox>>,
    cells: FxHashMap<Cell, Vec<usize>>,
    oversized: Vec<usize>,
}

impl PlayerIndex {
    fn matches(&self, registry: &Arc<PlayerRegistry>) -> bool {
        self.registry.as_ptr() == Arc::as_ptr(registry)
    }

    fn rebuild(&mut self, registry: &Arc<PlayerRegistry>) {
        self.slots.clear();
        self.uuids.clear();
        self.ranges.clear();
        self.cells.clear();
        self.oversized.clear();
        self.bounds.clear();
        for (slot, player) in registry.iter().enumerate() {
            let entity = player.get_entity();
            self.slots.insert(entity.entity_id, slot);
            self.uuids.entry(player.gameprofile.id).or_insert(slot);
            let bounds = entity.bounding_box.load();
            self.bounds.push(AtomicCell::new(bounds));
            let range = Index::entity_range(&bounds);
            self.ranges.push(range);
            self.insert(slot, range);
        }
        self.registry = Arc::downgrade(registry);
    }

    fn insert(&mut self, slot: usize, range: Option<CellRange>) {
        if let Some(range) = range {
            for cell in range.cells() {
                self.cells.entry(cell).or_default().push(slot);
            }
        } else {
            self.oversized.push(slot);
        }
    }

    fn update(&mut self, entity_id: i32, area: &BoundingBox) {
        let Some(&slot) = self.slots.get(&entity_id) else {
            return;
        };
        self.bounds[slot].store(*area);
        let next = Index::entity_range(area);
        let previous = self.ranges[slot];
        if previous == next {
            return;
        }
        if let Some(previous) = previous {
            for cell in previous.cells() {
                if let std::collections::hash_map::Entry::Occupied(mut entry) =
                    self.cells.entry(cell)
                {
                    entry.get_mut().retain(|member| *member != slot);
                    if entry.get().is_empty() {
                        entry.remove();
                    }
                }
            }
        } else {
            self.oversized.retain(|member| *member != slot);
        }
        self.ranges[slot] = next;
        self.insert(slot, next);
    }

    fn intersects(&self, slot: usize, area: &BoundingBox) -> bool {
        area.intersects(&self.bounds[slot].load())
    }

    fn candidates(&self, area: &BoundingBox) -> Vec<usize> {
        let Some(range) = CellRange::of(area) else {
            return (0..self.bounds.len()).collect();
        };
        let mut slots: Vec<usize> = self.oversized.clone();
        if range.count() <= self.cells.len() as u64 {
            for cell in range.cells() {
                if let Some(members) = self.cells.get(&cell) {
                    slots.extend(members.iter().copied());
                }
            }
        } else {
            for (&cell, members) in &self.cells {
                if range.contains(cell) {
                    slots.extend(members.iter().copied());
                }
            }
        }
        slots.sort_unstable();
        slots.dedup();
        slots
    }
}

/// Releases a reserved entity UUID when `World::add_entity_silent` finishes or unwinds.
pub struct PendingUuidGuard<'a> {
    pending_uuids: &'a Mutex<FxHashSet<Uuid>>,
    uuid: Uuid,
}

impl Drop for PendingUuidGuard<'_> {
    fn drop(&mut self) {
        self.pending_uuids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.uuid);
    }
}

/// Live broad phase for the world's non-player entity queries.
#[derive(Default)]
pub struct EntityIndex {
    inner: RwLock<Index>,
    players: RwLock<PlayerIndex>,
    pending_uuids: Mutex<FxHashSet<Uuid>>,
}

impl EntityIndex {
    /// Atomically reserves `uuid` if neither another pending registration nor `is_taken` owns it.
    pub fn try_claim_entity_uuid(
        &self,
        uuid: Uuid,
        is_taken: impl FnOnce() -> bool,
    ) -> Option<PendingUuidGuard<'_>> {
        let mut pending = self
            .pending_uuids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if pending.contains(&uuid) || is_taken() {
            return None;
        }
        pending.insert(uuid);
        drop(pending);
        Some(PendingUuidGuard {
            pending_uuids: &self.pending_uuids,
            uuid,
        })
    }

    fn with_index<T>(&self, store: &EntityStore, query: impl FnOnce(&Index) -> T) -> T {
        let generation = store.generation();
        let index = self
            .inner
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if index.generation == generation {
            return query(&index);
        }
        drop(index);
        let mut index = self
            .inner
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if index.generation != store.generation() {
            index.rebuild_from(store);
        }
        query(&index)
    }

    fn with_players<T>(
        &self,
        registry: &Arc<PlayerRegistry>,
        query: impl FnOnce(&PlayerIndex) -> T,
    ) -> T {
        let index = self
            .players
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if index.matches(registry) {
            return query(&index);
        }
        drop(index);
        let mut index = self
            .players
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !index.matches(registry) {
            index.rebuild(registry);
        }
        query(&index)
    }

    /// Appends `entity` to `store` and updates the index atomically in O(1) amortised time.
    ///
    /// Lock order is strictly `entity_index.inner` -> `entities.inner`, matching `rebuild_from`.
    pub fn add_entity(&self, store: &EntityStore, entity: &Arc<dyn EntityBase>) {
        let mut index = self
            .inner
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (prev_gen, next_gen) = store.push(Arc::clone(entity));
        if index.generation == prev_gen {
            index.push_entity(entity);
            index.generation = next_gen;
        }
    }

    /// Appends `entity` to `store` if no live entity already holds its UUID, updating the
    /// index atomically in O(1) amortised time.
    pub fn add_entity_if_uuid_absent(
        &self,
        store: &EntityStore,
        entity: &Arc<dyn EntityBase>,
    ) -> bool {
        let mut index = self
            .inner
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some((prev_gen, next_gen)) = store.push_if_uuid_absent(Arc::clone(entity)) else {
            return false;
        };
        if index.generation == prev_gen {
            index.push_entity(entity);
            index.generation = next_gen;
        }
        true
    }

    /// Removes the entity from `store` and updates the index atomically in O(1) amortised time.
    pub fn remove_entity(&self, store: &EntityStore, entity_id: i32, entity_uuid: Uuid) {
        let mut index = self
            .inner
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some((prev_gen, next_gen)) = store.remove(entity_id, entity_uuid) else {
            return;
        };
        if index.generation == prev_gen {
            index.remove_entity(entity_id, entity_uuid);
            index.generation = next_gen;
        }
    }

    /// Removes a batch of entities by ID from `store` and updates the index atomically.
    pub fn remove_entities_by_id(&self, store: &EntityStore, ids: &FxHashSet<i32>) {
        let mut index = self
            .inner
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some((prev_gen, next_gen, removed)) = store.remove_many_by_id(ids) else {
            return;
        };
        if index.generation == prev_gen {
            for (entity_id, entity_uuid) in removed {
                index.remove_entity(entity_id, entity_uuid);
            }
            index.generation = next_gen;
        }
    }

    /// Appends a batch of entities to `store` and updates the index atomically.
    pub fn extend_entities(&self, store: &EntityStore, entities: &[Arc<dyn EntityBase>]) {
        if entities.is_empty() {
            return;
        }
        let mut index = self
            .inner
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some((prev_gen, next_gen)) = store.extend(entities.iter().cloned()) else {
            return;
        };
        if index.generation == prev_gen {
            for entity in entities {
                index.push_entity(entity);
            }
            index.generation = next_gen;
        }
    }

    pub fn has_any(&self, store: &EntityStore, area: &BoundingBox) -> bool {
        if store.is_empty() {
            return false;
        }
        self.with_index(store, |index| index.has_any(area))
    }

    pub fn query(
        &self,
        store: &EntityStore,
        area: BoundingBox,
    ) -> impl Iterator<Item = Arc<dyn EntityBase>> + use<> {
        self.query_types(store, area, |_| true)
    }

    /// Like [`Self::query`], limited to entity types that pass `matches`.
    pub fn query_types<F: Fn(&'static EntityType) -> bool>(
        &self,
        store: &EntityStore,
        area: BoundingBox,
        matches: F,
    ) -> impl Iterator<Item = Arc<dyn EntityBase>> + use<F> {
        let entities = self.with_index(store, |index| {
            let slots = index.candidates(&area, matches);
            slots
        });
        slots.into_iter().map(move |slot| registry[slot].clone())
    }

    pub fn query_players(
        &self,
        registry: Arc<PlayerRegistry>,
        area: BoundingBox,
    ) -> impl Iterator<Item = Arc<Player>> + use<> {
        let slots = self.with_players(&registry, |index| {
            let mut slots = index.candidates(&area);
            slots.retain(|&slot| index.intersects(slot, &area));
            slots
        });
        slots.into_iter().map(move |slot| registry[slot].clone())
    }

    /// Mobs with game event listeners whose body overlaps `area`, in list order.
    pub fn listeners(
        &self,
        store: &EntityStore,
        area: BoundingBox,
    ) -> impl Iterator<Item = Arc<dyn EntityBase>> + use<> {
        let entities = self.with_index(store, |index| {
            index
                .listeners
                .iter()
                .copied()
                .filter(|&slot| index.intersects(slot, &area))
                .collect()
        });
        slots.into_iter().map(move |slot| registry[slot].clone())
    }

    pub fn by_id(&self, store: &EntityStore, id: i32) -> Option<Arc<dyn EntityBase>> {
        self.with_index(store, |index| {
            let slot = *index.slots.get(&id)?;
            index.get(slot)
        })
    }

    /// The first entity with `uuid` in registry order, without a scan.
    pub fn by_uuid(&self, store: &EntityStore, uuid: Uuid) -> Option<Arc<dyn EntityBase>> {
        self.with_index(store, |index| {
            let slot = *index.uuids.get(&uuid)?;
            index.get(slot)
        })
    }

    pub fn player_by_id(&self, registry: &Arc<PlayerRegistry>, id: i32) -> Option<Arc<Player>> {
        let slot = self.with_players(registry, |index| index.slots.get(&id).copied())?;
        Some(registry[slot].clone())
    }

    pub fn player_by_uuid(
        &self,
        registry: &Arc<PlayerRegistry>,
        uuid: Uuid,
    ) -> Option<Arc<Player>> {
        let slot = self.with_players(registry, |index| index.uuids.get(&uuid).copied())?;
        Some(registry[slot].clone())
    }

    pub fn set_bounds(&self, entity_id: i32, bounds: &AtomicCell<BoundingBox>, area: BoundingBox) {
        let index = self
            .inner
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let next = Index::entity_range(&area);
        match index.slots.get(&entity_id) {
            None => {
                bounds.store(area);
                return;
            }
            Some(&slot) if index.ranges[slot] == next => {
                index.bounds[slot].store(area);
                bounds.store(area);
                return;
            }
            Some(_) => {}
        }
        drop(index);
        let mut index = self
            .inner
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        index.update(entity_id, &area);
        bounds.store(area);
    }

    pub fn set_player_bounds(
        &self,
        entity_id: i32,
        bounds: &AtomicCell<BoundingBox>,
        area: BoundingBox,
    ) {
        let index = self
            .players
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let next = Index::entity_range(&area);
        match index.slots.get(&entity_id) {
            None => {
                bounds.store(area);
                return;
            }
            Some(&slot) if index.ranges[slot] == next => {
                index.bounds[slot].store(area);
                bounds.store(area);
                return;
            }
            Some(_) => {}
        }
        drop(index);
        let mut index = self
            .players
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        index.update(entity_id, &area);
        bounds.store(area);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::{
        Entity, ai::test_support::world, interaction::InteractionEntity, passive::cow::CowEntity,
    };
    use pumpkin_data::entity::EntityType;
    use pumpkin_util::math::vector3::Vector3;

    fn ids(world: &super::super::World, area: &BoundingBox) -> Vec<i32> {
        world
            .get_entities_at_box(area)
            .iter()
            .map(|entity| entity.get_entity().entity_id)
            .collect()
    }

    #[tokio::test]
    async fn queries_follow_moves_resizes_and_registry_replacement()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let body = CowEntity::new(Entity::new(
            world.clone(),
            Vector3::new(-4.7, 64.0, 0.0),
            &EntityType::COW,
        ));
        world.entities.store(Arc::new(vec![body.clone()]));
        let area = BoundingBox::new(
            Vector3::new(-4.2, 64.0, -0.1),
            Vector3::new(-4.1, 65.0, 0.1),
        );
        assert!(ids(&world, &area).is_empty());
        assert!(
            world
                .get_entity_by_uuid(body.get_entity().entity_uuid)
                .is_some()
        );
        // A bound change within the same grid cells still changes exact membership.
        body.get_entity().set_pos(Vector3::new(-4.6, 64.0, 0.0));
        assert_eq!(ids(&world, &area), [body.get_entity().entity_id]);
        body.get_entity().set_pos(Vector3::new(8.0, 64.0, 0.0));
        assert!(ids(&world, &area).is_empty());
        body.get_entity().bounding_box.store(BoundingBox::new(
            Vector3::new(-5.0, 64.0, -13.0),
            Vector3::new(21.0, 65.0, 13.0),
        ));
        assert_eq!(ids(&world, &area), [body.get_entity().entity_id]);
        body.get_entity()
            .set_pose(pumpkin_data::entity::EntityPose::Dying);
        assert!(ids(&world, &area).is_empty());
        let replacement = InteractionEntity::new(Entity::new(
            world.clone(),
            Vector3::new(-4.0, 64.0, 0.0),
            &EntityType::INTERACTION,
        ));
        world.entities.store(Arc::new(vec![replacement.clone()]));
        assert_eq!(ids(&world, &area), [replacement.entity.entity_id]);
        assert!(
            world
                .get_entity_by_id(body.get_entity().entity_id)
                .is_none()
        );
        assert!(
            world
                .get_entity_by_uuid(body.get_entity().entity_uuid)
                .is_none()
        );
        assert!(
            world
                .get_entity_by_uuid(replacement.entity.entity_uuid)
                .is_some()
        );
        world.entities.store(Arc::new(Vec::new()));
        let removed = Arc::downgrade(&replacement);
        assert!(ids(&world, &area).is_empty());
        drop(replacement);
        assert!(removed.upgrade().is_none());
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn queries_keep_order_and_coverage_across_cells_and_oversized_bounds()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let near = InteractionEntity::new(Entity::new(
            world.clone(),
            Vector3::new(-0.1, 64.0, 0.0),
            &EntityType::INTERACTION,
        ));
        let wide = InteractionEntity::new(Entity::new(
            world.clone(),
            Vector3::new(100.0, 64.0, 0.0),
            &EntityType::INTERACTION,
        ));
        wide.set_width(220.0);
        world
            .entities
            .store(Arc::new(vec![wide.clone(), near.clone()]));
        let area = BoundingBox::new(Vector3::new(-1.0, 63.0, -1.0), Vector3::new(1.0, 66.0, 1.0));
        assert_eq!(
            ids(&world, &area),
            [wide.entity.entity_id, near.entity.entity_id]
        );
        let huge = BoundingBox::new(
            Vector3::new(-1e20, -1e20, -1e20),
            Vector3::new(1e20, 1e20, 1e20),
        );
        assert_eq!(
            ids(&world, &huge),
            [wide.entity.entity_id, near.entity.entity_id]
        );
        // Registry order can change independently of bounds, including island spawn ordering.
        world
            .entities
            .store(Arc::new(vec![near.clone(), wide.clone()]));
        assert_eq!(
            ids(&world, &area),
            [near.entity.entity_id, wide.entity.entity_id]
        );
        wide.set_width(1.0);
        assert_eq!(ids(&world, &area), [near.entity.entity_id]);
        let mut found = Vec::new();
        world.extend_entities_in_box_where(&mut found, usize::MAX, area, |_| true);
        assert_eq!(
            found
                .iter()
                .map(|entity| entity.get_entity().entity_id)
                .collect::<Vec<_>>(),
            [near.entity.entity_id]
        );
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn transferred_bounds_update_the_destination_index()
    -> Result<(), Box<dyn std::error::Error>> {
        let source_folder = tempfile::tempdir()?;
        let destination_folder = tempfile::tempdir()?;
        let source = world(&source_folder);
        let destination = world(&destination_folder);
        let body = CowEntity::new(Entity::new(
            source.clone(),
            Vector3::new(1.0, 64.0, 0.0),
            &EntityType::COW,
        ));
        let area = BoundingBox::new(Vector3::new(0.0, 63.0, -1.0), Vector3::new(2.0, 66.0, 1.0));
        source.entities.store(Arc::new(vec![body.clone()]));
        assert_eq!(ids(&source, &area), [body.get_entity().entity_id]);
        source.entities.store(Arc::new(Vec::new()));
        body.get_entity().set_world(destination.clone());
        destination.entities.store(Arc::new(vec![body.clone()]));
        assert_eq!(ids(&destination, &area), [body.get_entity().entity_id]);
        body.get_entity().set_pos(Vector3::new(20.0, 64.0, 0.0));
        assert!(ids(&source, &area).is_empty());
        assert!(ids(&destination, &area).is_empty());
        assert_eq!(
            ids(&destination, &area.expand(20.0, 0.0, 0.0)),
            [body.get_entity().entity_id]
        );
        source.level.shutdown().await;
        destination.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn spawn_remove_compaction_and_order_spawns_keep_list_and_query_order()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let mut spawned = Vec::new();
        for i in 0..320 {
            let e = InteractionEntity::new(Entity::new(
                world.clone(),
                Vector3::new(0.0, 64.0, 0.0),
                &EntityType::INTERACTION,
            ));
            if i % 2 == 0 {
                world.spawn_entity_non_save(e.clone());
            } else {
                assert!(world.add_entity_silent(e.clone()));
                // Duplicate live UUID must be rejected.
                assert!(!world.add_entity_silent(e.clone()));
            }
            assert!(world.get_entity_by_id(e.entity.entity_id).is_some());
            assert!(world.get_entity_by_uuid(e.entity.entity_uuid).is_some());
            spawned.push(e);
        }
        assert_eq!(world.entities.len(), 320);

        // Remove >50% to trigger compaction in both EntityStore and EntityIndex.
        // Calling `load()` first populates the snapshot cache; discarding must still
        // drop removed entities immediately even while other entities remain live.
        drop(world.entities.load());
        for e in spawned.iter().step_by(2) {
            let weak = Arc::downgrade(e);
            assert!(world.discard_entity(e.as_ref()));
            assert!(world.get_entity_by_id(e.entity.entity_id).is_none());
            // Only the local `spawned` Vec should still own `e` (refcount == 1).
            assert_eq!(weak.strong_count(), 1);
        }
        let expected_ids: Vec<i32> = spawned
            .iter()
            .skip(1)
            .step_by(2)
            .map(|e| e.entity.entity_id)
            .collect();
        let list_ids: Vec<i32> = world
            .entities
            .load()
            .iter()
            .map(|e| e.get_entity().entity_id)
            .collect();
        assert_eq!(list_ids, expected_ids);

        let area = BoundingBox::new(Vector3::new(-2.0, 62.0, -2.0), Vector3::new(2.0, 68.0, 2.0));
        assert_eq!(ids(&world, &area), expected_ids);

        // Reorder three newly spawned entities as if parallel islands finished out of order.
        let s0 = InteractionEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.0, 64.0, 0.0),
            &EntityType::INTERACTION,
        ));
        let s1 = InteractionEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.0, 64.0, 0.0),
            &EntityType::INTERACTION,
        ));
        let s2 = InteractionEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.0, 64.0, 0.0),
            &EntityType::INTERACTION,
        ));
        world.spawn_entity_non_save(s2.clone());
        world.spawn_entity_non_save(s0.clone());
        world.spawn_entity_non_save(s1.clone());
        let mut rank = FxHashMap::default();
        rank.insert(s0.entity.entity_id, 0);
        rank.insert(s1.entity.entity_id, 1);
        rank.insert(s2.entity.entity_id, 2);
        world.entities.order_spawns(&rank);

        let mut expected_after = expected_ids;
        expected_after.extend([
            s0.entity.entity_id,
            s1.entity.entity_id,
            s2.entity.entity_id,
        ]);
        let list_after: Vec<i32> = world
            .entities
            .load()
            .iter()
            .map(|e| e.get_entity().entity_id)
            .collect();
        assert_eq!(list_after, expected_after);
        assert_eq!(ids(&world, &area), expected_after);

        // Calling order_spawns when already ordered must not bump generation.
        let generation_before = world.entities.generation();
        world.entities.order_spawns(&rank);
        assert_eq!(world.entities.generation(), generation_before);

        world.level.shutdown().await;
        Ok(())
    }
}
