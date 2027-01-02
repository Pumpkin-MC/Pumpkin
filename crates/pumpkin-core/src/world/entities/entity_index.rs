use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock, Weak};

use crate::world::player_search::{MIN_PLAYERS_TO_SORT, PlayerPositions};
use pumpkin_data::entity::EntityType;
use pumpkin_util::math::{boundingbox::BoundingBox, vector2::Vector2, vector3::Vector3};
use pumpkin_world::region::{RegionDirectory, RegionMember};
use rustc_hash::{FxHashMap, FxHashSet};
use uuid::Uuid;

use crate::entity::EntityBase;
use crate::entity::mob::has_game_event_listener;
use crate::entity::player::Player;
use crossbeam::atomic::AtomicCell;

use super::EntityRegistry;
use crate::world::PlayerRegistry;

type Cell = [i32; 3];
type Column = [i32; 2];

pub(in crate::world) const CELL_SIZE: f64 = 4.0;
const COLUMN_SIZE: f64 = 16.0;
const PLAYER_FINE_CELL_SIZE: f64 = 4.0;
const PLAYER_COARSE_CELL_SIZE: f64 = 32.0;
// This limits index allocation, not entity size or query coverage.
const MAX_ENTITY_CELLS: u64 = 64;
const MAX_ENTITY_COLUMNS: u64 = 64;
const SMALL_QUERY_CELL_LIMIT: u64 = 32;
const COMPACT_MIN_SLOTS: usize = 256;
const SPATIAL_SHARDS: usize = 64;
const SLOT_LOCKS: usize = 256;
const MOVE_LOG_SIZE: usize = 1024;
const MOVE_LOG_MASK: usize = MOVE_LOG_SIZE - 1;

#[inline]
const fn move_log_tag(seq: u64) -> u64 {
    (seq & 0x7FFF_FFFF) + 1
}

#[inline]
const fn cell_shard(cell: Cell) -> usize {
    let h = (cell[0].cast_unsigned() as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ (cell[1].cast_unsigned() as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9)
        ^ (cell[2].cast_unsigned() as u64).wrapping_mul(0x94D0_49BB_1331_11EB);
    ((h >> 58) as usize) & (SPATIAL_SHARDS - 1)
}

#[inline]
const fn column_shard(col: Column) -> usize {
    let h = (col[0].cast_unsigned() as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ (col[1].cast_unsigned() as u64).wrapping_mul(0x94D0_49BB_1331_11EB);
    ((h >> 58) as usize) & (SPATIAL_SHARDS - 1)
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

    const fn contains(self, cell: Cell) -> bool {
        self.min[0] <= cell[0]
            && cell[0] <= self.max[0]
            && self.min[1] <= cell[1]
            && cell[1] <= self.max[1]
            && self.min[2] <= cell[2]
            && cell[2] <= self.max[2]
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ColumnRange {
    min: Column,
    max: Column,
}

impl ColumnRange {
    fn of_xz(min_x: f64, max_x: f64, min_z: f64, max_z: f64, size: f64) -> Option<Self> {
        if !min_x.is_finite()
            || !max_x.is_finite()
            || !min_z.is_finite()
            || !max_z.is_finite()
            || min_x > max_x
            || min_z > max_z
        {
            return None;
        }
        Some(Self {
            min: [(min_x / size).floor() as i32, (min_z / size).floor() as i32],
            max: [(max_x / size).floor() as i32, (max_z / size).floor() as i32],
        })
    }

    fn of(area: &BoundingBox, size: f64) -> Option<Self> {
        if !area.min.y.is_finite() || !area.max.y.is_finite() || area.min.y > area.max.y {
            return None;
        }
        Self::of_xz(area.min.x, area.max.x, area.min.z, area.max.z, size)
    }

    fn count(self) -> u64 {
        let dx = (i64::from(self.max[0]) - i64::from(self.min[0]) + 1) as u64;
        let dz = (i64::from(self.max[1]) - i64::from(self.min[1]) + 1) as u64;
        dx.saturating_mul(dz)
    }

    fn columns(self) -> impl Iterator<Item = Column> {
        (self.min[0]..=self.max[0])
            .flat_map(move |x| (self.min[1]..=self.max[1]).map(move |z| [x, z]))
    }

    const fn contains(self, col: Column) -> bool {
        self.min[0] <= col[0]
            && col[0] <= self.max[0]
            && self.min[1] <= col[1]
            && col[1] <= self.max[1]
    }
}

struct Index {
    synced_gen: u64,
    /// Monotonically-ordered tombstoned slots matching registry list order.
    entities: Vec<Option<Weak<dyn EntityBase>>>,
    tombstones: usize,
    slots: FxHashMap<i32, usize>,
    uuids: FxHashMap<Uuid, usize>,
    duplicate_uuids: FxHashMap<Uuid, BTreeSet<usize>>,
    ranges: Vec<AtomicCell<Option<CellRange>>>,
    column_ranges: Vec<AtomicCell<Option<ColumnRange>>>,
    /// Copy of each entity's bounds, so exact tests skip the entity itself.
    bounds: Vec<AtomicCell<BoundingBox>>,
    types: Vec<&'static EntityType>,
    /// Mobs with game event listeners, in list order.
    listeners: Vec<usize>,
    // Parts can extend beyond the parent box. Keep them out of ticking and saving.
    // Stored as `(owner_entity_id, part)` so removing an owner drops its parts immediately.
    parts: Vec<(i32, Weak<dyn EntityBase>)>,
    cell_shards: [RwLock<FxHashMap<Cell, Vec<usize>>>; SPATIAL_SHARDS],
    cell_count: AtomicUsize,
    oversized: RwLock<Vec<usize>>,
    oversized_len: AtomicUsize,
    column_shards: [RwLock<FxHashMap<Column, Vec<usize>>>; SPATIAL_SHARDS],
    column_count: AtomicUsize,
    column_oversized: RwLock<Vec<usize>>,
    column_oversized_len: AtomicUsize,
    slot_locks: Box<[Mutex<()>; SLOT_LOCKS]>,
    /// Monotonic counter + ring of `(tag << 32) | slot` published on cross-cell/column moves
    /// before removing from old shards, so concurrent multi-shard readers never miss moving entities.
    move_seq: AtomicU64,
    move_log: Box<[AtomicU64; MOVE_LOG_SIZE]>,
}

impl Default for Index {
    fn default() -> Self {
        Self {
            synced_gen: 0,
            entities: Vec::new(),
            tombstones: 0,
            slots: FxHashMap::default(),
            uuids: FxHashMap::default(),
            duplicate_uuids: FxHashMap::default(),
            ranges: Vec::new(),
            column_ranges: Vec::new(),
            bounds: Vec::new(),
            types: Vec::new(),
            listeners: Vec::new(),
            parts: Vec::new(),
            cell_shards: std::array::from_fn(|_| RwLock::default()),
            cell_count: AtomicUsize::new(0),
            oversized: RwLock::default(),
            oversized_len: AtomicUsize::new(0),
            column_shards: std::array::from_fn(|_| RwLock::default()),
            column_count: AtomicUsize::new(0),
            column_oversized: RwLock::default(),
            column_oversized_len: AtomicUsize::new(0),
            slot_locks: Box::new(std::array::from_fn(|_| Mutex::new(()))),
            move_seq: AtomicU64::new(0),
            move_log: Box::new(std::array::from_fn(|_| AtomicU64::new(0))),
        }
    }
}

impl Index {
    fn clear_contents(&mut self) {
        self.entities.clear();
        self.tombstones = 0;
        self.slots.clear();
        self.uuids.clear();
        self.duplicate_uuids.clear();
        self.ranges.clear();
        self.column_ranges.clear();
        for shard in &mut self.cell_shards {
            shard
                .get_mut()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clear();
        }
        *self.cell_count.get_mut() = 0;
        self.oversized
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        *self.oversized_len.get_mut() = 0;
        for shard in &mut self.column_shards {
            shard
                .get_mut()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clear();
        }
        *self.column_count.get_mut() = 0;
        self.column_oversized
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
        *self.column_oversized_len.get_mut() = 0;
        *self.move_seq.get_mut() = 0;
        for entry in &mut *self.move_log {
            *entry.get_mut() = 0;
        }
        self.types.clear();
        self.bounds.clear();
        self.listeners.clear();
        self.parts.clear();
    }

    fn rebuild_from_iter<'a>(
        &mut self,
        generation: u64,
        entities: impl Iterator<Item = &'a Arc<dyn EntityBase>>,
    ) {
        self.clear_contents();
        for registered in entities {
            self.push_entity(registered);
        }
        self.synced_gen = generation;
    }

    fn compact_in_place(&mut self) {
        let live: Vec<Arc<dyn EntityBase>> = self
            .entities
            .iter()
            .flatten()
            .filter_map(Weak::upgrade)
            .collect();
        self.clear_contents();
        for registered in &live {
            self.push_entity(registered);
        }
    }

    fn push_entity_with_meta(
        &mut self,
        registered: &Arc<dyn EntityBase>,
        is_listener: bool,
        sub_parts: Vec<Weak<dyn EntityBase>>,
    ) {
        let slot = self.entities.len();
        let entity = registered.get_entity();
        self.entities.push(Some(Arc::downgrade(registered)));
        self.slots.insert(entity.entity_id, slot);
        // The first in list order wins, like a linear search.
        if *self.uuids.entry(entity.entity_uuid).or_insert(slot) != slot {
            self.duplicate_uuids
                .entry(entity.entity_uuid)
                .or_default()
                .insert(slot);
        }
        self.types.push(entity.entity_type);
        if is_listener {
            self.listeners.push(slot);
        }
        for part in sub_parts {
            self.parts.push((entity.entity_id, part));
        }
        let bounds = entity.bounding_box.load();
        self.bounds.push(AtomicCell::new(bounds));
        let range = Self::entity_range(&bounds);
        self.ranges.push(AtomicCell::new(range));
        self.insert_cell_mut(slot, range);
        let col_range = Self::entity_column_range(&bounds);
        self.column_ranges.push(AtomicCell::new(col_range));
        self.insert_column_mut(slot, col_range);
    }

    fn push_entity(&mut self, registered: &Arc<dyn EntityBase>) {
        let (is_listener, sub_parts) = Self::extract_entity_meta(registered.as_ref());
        self.push_entity_with_meta(registered, is_listener, sub_parts);
    }

    fn extract_entity_meta(registered: &dyn EntityBase) -> (bool, Vec<Weak<dyn EntityBase>>) {
        let mut is_listener = false;
        let mut sub_parts = Vec::new();
        if let Some(mob) = registered.get_mob() {
            is_listener = has_game_event_listener(mob);
            mob.collect_sub_entities(&mut sub_parts);
        }
        (is_listener, sub_parts)
    }

    fn remove_entity(&mut self, entity: &crate::entity::Entity) {
        let entity_id = entity.entity_id;
        let Some(slot) = self.slots.remove(&entity_id) else {
            return;
        };
        self.entities[slot] = None;
        let uuid = entity.entity_uuid;
        if let Some(duplicates) = self.duplicate_uuids.get_mut(&uuid) {
            if self.uuids.get(&uuid) == Some(&slot) {
                if let Some(next) = duplicates.pop_first() {
                    self.uuids.insert(uuid, next);
                }
            } else {
                duplicates.remove(&slot);
            }
            if duplicates.is_empty() {
                self.duplicate_uuids.remove(&uuid);
            }
        } else {
            self.uuids.remove(&uuid);
        }
        self.tombstones += 1;
        let range = self.ranges[slot].swap(None);
        self.remove_cell_mut(slot, range);
        let col_range = self.column_ranges[slot].swap(None);
        self.remove_column_mut(slot, col_range);
        if !self.listeners.is_empty() {
            self.listeners.retain(|&s| s != slot);
        }
        if !self.parts.is_empty() {
            self.parts
                .retain(|(owner, weak)| *owner != entity_id && weak.strong_count() > 0);
        }
    }

    fn entity_range(area: &BoundingBox) -> Option<CellRange> {
        CellRange::of(area).filter(|range| range.count() <= MAX_ENTITY_CELLS)
    }

    fn entity_column_range(area: &BoundingBox) -> Option<ColumnRange> {
        ColumnRange::of(area, COLUMN_SIZE).filter(|range| range.count() <= MAX_ENTITY_COLUMNS)
    }

    fn insert_cell_mut(&mut self, slot: usize, range: Option<CellRange>) {
        if let Some(range) = range {
            for cell in range.cells() {
                let map = self.cell_shards[cell_shard(cell)]
                    .get_mut()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                match map.entry(cell) {
                    std::collections::hash_map::Entry::Vacant(entry) => {
                        entry.insert(vec![slot]);
                        *self.cell_count.get_mut() += 1;
                    }
                    std::collections::hash_map::Entry::Occupied(mut entry) => {
                        entry.get_mut().push(slot);
                    }
                }
            }
        } else {
            self.oversized
                .get_mut()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(slot);
            *self.oversized_len.get_mut() += 1;
        }
    }

    fn remove_cell_mut(&mut self, slot: usize, previous: Option<CellRange>) {
        if let Some(previous) = previous {
            for cell in previous.cells() {
                let map = self.cell_shards[cell_shard(cell)]
                    .get_mut()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let std::collections::hash_map::Entry::Occupied(mut entry) = map.entry(cell) {
                    entry.get_mut().retain(|member| *member != slot);
                    if entry.get().is_empty() {
                        entry.remove();
                        let count = self.cell_count.get_mut();
                        *count = count.saturating_sub(1);
                    }
                }
            }
        } else {
            let oversized = self
                .oversized
                .get_mut()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            oversized.retain(|member| *member != slot);
            *self.oversized_len.get_mut() = oversized.len();
        }
    }

    fn insert_column_mut(&mut self, slot: usize, range: Option<ColumnRange>) {
        if let Some(range) = range {
            for col in range.columns() {
                let map = self.column_shards[column_shard(col)]
                    .get_mut()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                match map.entry(col) {
                    std::collections::hash_map::Entry::Vacant(entry) => {
                        entry.insert(vec![slot]);
                        *self.column_count.get_mut() += 1;
                    }
                    std::collections::hash_map::Entry::Occupied(mut entry) => {
                        entry.get_mut().push(slot);
                    }
                }
            }
        } else {
            self.column_oversized
                .get_mut()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(slot);
            *self.column_oversized_len.get_mut() += 1;
        }
    }

    fn remove_column_mut(&mut self, slot: usize, previous: Option<ColumnRange>) {
        if let Some(previous) = previous {
            for col in previous.columns() {
                let map = self.column_shards[column_shard(col)]
                    .get_mut()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let std::collections::hash_map::Entry::Occupied(mut entry) = map.entry(col) {
                    entry.get_mut().retain(|member| *member != slot);
                    if entry.get().is_empty() {
                        entry.remove();
                        let count = self.column_count.get_mut();
                        *count = count.saturating_sub(1);
                    }
                }
            }
        } else {
            let oversized = self
                .column_oversized
                .get_mut()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            oversized.retain(|member| *member != slot);
            *self.column_oversized_len.get_mut() = oversized.len();
        }
    }

    fn insert_cell_concurrent(
        &self,
        slot: usize,
        next: Option<CellRange>,
        skip: Option<CellRange>,
    ) {
        if let Some(next) = next {
            for cell in next.cells() {
                if skip.is_some_and(|prev| prev.contains(cell)) {
                    continue;
                }
                let mut map = self.cell_shards[cell_shard(cell)]
                    .write()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                match map.entry(cell) {
                    std::collections::hash_map::Entry::Vacant(entry) => {
                        entry.insert(vec![slot]);
                        self.cell_count.fetch_add(1, Ordering::Relaxed);
                    }
                    std::collections::hash_map::Entry::Occupied(mut entry) => {
                        entry.get_mut().push(slot);
                    }
                }
            }
        } else if skip.is_some() {
            let mut oversized = self
                .oversized
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            oversized.push(slot);
            self.oversized_len.fetch_add(1, Ordering::Release);
        }
    }

    fn remove_cell_concurrent(
        &self,
        slot: usize,
        previous: Option<CellRange>,
        keep: Option<CellRange>,
    ) {
        if let Some(previous) = previous {
            for cell in previous.cells() {
                if keep.is_some_and(|next| next.contains(cell)) {
                    continue;
                }
                let mut map = self.cell_shards[cell_shard(cell)]
                    .write()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let std::collections::hash_map::Entry::Occupied(mut entry) = map.entry(cell) {
                    entry.get_mut().retain(|member| *member != slot);
                    if entry.get().is_empty() {
                        entry.remove();
                        self.cell_count.fetch_sub(1, Ordering::Relaxed);
                    }
                }
            }
        } else if keep.is_some() {
            let mut oversized = self
                .oversized
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let before = oversized.len();
            oversized.retain(|member| *member != slot);
            let removed = before - oversized.len();
            if removed > 0 {
                self.oversized_len.fetch_sub(removed, Ordering::Release);
            }
        }
    }

    fn insert_column_concurrent(
        &self,
        slot: usize,
        next: Option<ColumnRange>,
        skip: Option<ColumnRange>,
    ) {
        if let Some(next) = next {
            for col in next.columns() {
                if skip.is_some_and(|prev| prev.contains(col)) {
                    continue;
                }
                let mut map = self.column_shards[column_shard(col)]
                    .write()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                match map.entry(col) {
                    std::collections::hash_map::Entry::Vacant(entry) => {
                        entry.insert(vec![slot]);
                        self.column_count.fetch_add(1, Ordering::Relaxed);
                    }
                    std::collections::hash_map::Entry::Occupied(mut entry) => {
                        entry.get_mut().push(slot);
                    }
                }
            }
        } else if skip.is_some() {
            let mut oversized = self
                .column_oversized
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            oversized.push(slot);
            self.column_oversized_len.fetch_add(1, Ordering::Release);
        }
    }

    fn remove_column_concurrent(
        &self,
        slot: usize,
        previous: Option<ColumnRange>,
        keep: Option<ColumnRange>,
    ) {
        if let Some(previous) = previous {
            for col in previous.columns() {
                if keep.is_some_and(|next| next.contains(col)) {
                    continue;
                }
                let mut map = self.column_shards[column_shard(col)]
                    .write()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let std::collections::hash_map::Entry::Occupied(mut entry) = map.entry(col) {
                    entry.get_mut().retain(|member| *member != slot);
                    if entry.get().is_empty() {
                        entry.remove();
                        self.column_count.fetch_sub(1, Ordering::Relaxed);
                    }
                }
            }
        } else if keep.is_some() {
            let mut oversized = self
                .column_oversized
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let before = oversized.len();
            oversized.retain(|member| *member != slot);
            let removed = before - oversized.len();
            if removed > 0 {
                self.column_oversized_len
                    .fetch_sub(removed, Ordering::Release);
            }
        }
    }

    fn update_bounds(&self, entity_id: i32, bounds: &AtomicCell<BoundingBox>, area: BoundingBox) {
        let Some(&slot) = self.slots.get(&entity_id) else {
            bounds.store(area);
            return;
        };
        let next = Self::entity_range(&area);
        let next_col = Self::entity_column_range(&area);

        // Serialize updates per slot so same-entity bounds/range writes never tear,
        // without ever taking a global write lock on `EntityIndex::inner`.
        let _slot_guard = self.slot_locks[slot & (SLOT_LOCKS - 1)]
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        let previous = self.ranges[slot].load();
        let prev_col = self.column_ranges[slot].load();
        if previous == next && prev_col == next_col {
            self.bounds[slot].store(area);
            bounds.store(area);
            return;
        }

        if previous != next {
            self.insert_cell_concurrent(slot, next, previous);
            self.ranges[slot].store(next);
        }
        if prev_col != next_col {
            self.insert_column_concurrent(slot, next_col, prev_col);
            self.column_ranges[slot].store(next_col);
        }

        self.bounds[slot].store(area);
        bounds.store(area);

        // Publish the move before removing from old shards so concurrent multi-shard readers
        // either observe the new shards/oversized list or pick up `slot` from `move_log`.
        let seq = self.move_seq.fetch_add(1, Ordering::AcqRel);
        let packed = u32::try_from(slot).map_or(0, |s| (move_log_tag(seq) << 32) | u64::from(s));
        self.move_log[(seq as usize) & MOVE_LOG_MASK].store(packed, Ordering::Release);

        if previous != next {
            self.remove_cell_concurrent(slot, previous, next);
        }
        if prev_col != next_col {
            self.remove_column_concurrent(slot, prev_col, next_col);
        }
    }

    fn collect_moved_slots(
        &self,
        seq_before: u64,
        seq_after: u64,
        slots: &mut Vec<usize>,
        matches: impl Fn(&usize) -> bool,
    ) -> bool {
        if seq_after == seq_before {
            return true;
        }
        if seq_after.saturating_sub(seq_before) > MOVE_LOG_SIZE as u64 {
            return false;
        }
        for seq in seq_before..seq_after {
            let expected_tag = move_log_tag(seq);
            let entry = &self.move_log[(seq as usize) & MOVE_LOG_MASK];
            let mut packed = entry.load(Ordering::Acquire);
            let mut spins = 0u32;
            while (packed >> 32) != expected_tag && spins < 64 {
                std::hint::spin_loop();
                packed = entry.load(Ordering::Acquire);
                spins += 1;
            }
            if (packed >> 32) != expected_tag {
                return false;
            }
            let slot = (packed & 0xFFFF_FFFF) as usize;
            if slot < self.entities.len() && matches(&slot) {
                slots.push(slot);
            }
        }
        true
    }

    fn intersects(&self, slot: usize, area: &BoundingBox) -> bool {
        area.intersects(&self.bounds[slot].load())
    }

    fn intersecting_entities(
        &self,
        area: &BoundingBox,
        matches: impl Fn(&'static EntityType) -> bool,
    ) -> Vec<Arc<dyn EntityBase>> {
        let slots = self.candidates(area, matches);
        slots
            .into_iter()
            .filter(|&slot| self.intersects(slot, area))
            .filter_map(|slot| self.entities[slot].as_ref().and_then(Weak::upgrade))
            .collect()
    }

    /// Slots in registry order whose type passes `matches` and whose cells touch `area`.
    fn candidates(
        &self,
        area: &BoundingBox,
        matches: impl Fn(&'static EntityType) -> bool,
    ) -> Vec<usize> {
        let matches = |slot: &usize| self.entities[*slot].is_some() && matches(self.types[*slot]);
        let Some(range) = CellRange::of(area) else {
            return (0..self.entities.len()).filter(matches).collect();
        };
        let seq_before = self.move_seq.load(Ordering::Acquire);
        let mut slots = if range.count() <= SMALL_QUERY_CELL_LIMIT
            && range.count() <= self.cell_count.load(Ordering::Relaxed) as u64
        {
            let mut slots = Vec::new();
            for cell in range.cells() {
                let shard = self.cell_shards[cell_shard(cell)]
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(members) = shard.get(&cell) {
                    slots.extend(members.iter().copied().filter(matches));
                }
            }
            if self.oversized_len.load(Ordering::Acquire) > 0 {
                slots.extend(
                    self.oversized
                        .read()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .iter()
                        .copied()
                        .filter(matches),
                );
            }
            slots
        } else if let Some(col_range) = ColumnRange::of(area, COLUMN_SIZE) {
            let mut slots = Vec::new();
            if col_range.count() <= self.column_count.load(Ordering::Relaxed) as u64 {
                for col in col_range.columns() {
                    let shard = self.column_shards[column_shard(col)]
                        .read()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if let Some(members) = shard.get(&col) {
                        slots.extend(members.iter().copied().filter(matches));
                    }
                }
            } else {
                for shard_lock in &self.column_shards {
                    let shard = shard_lock
                        .read()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    for (&col, members) in shard.iter() {
                        if col_range.contains(col) {
                            slots.extend(members.iter().copied().filter(matches));
                        }
                    }
                }
            }
            if self.column_oversized_len.load(Ordering::Acquire) > 0 {
                slots.extend(
                    self.column_oversized
                        .read()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .iter()
                        .copied()
                        .filter(matches),
                );
            }
            slots
        } else {
            return (0..self.entities.len()).filter(matches).collect();
        };
        let seq_after = self.move_seq.load(Ordering::Acquire);
        if !self.collect_moved_slots(seq_before, seq_after, &mut slots, matches) {
            return (0..self.entities.len()).filter(matches).collect();
        }
        // Keep the registry order, including entities spanning several cells.
        slots.sort_unstable();
        slots.dedup();
        slots
    }

    fn entities_in_chunks(&self, chunks: &FxHashSet<Vector2<i32>>) -> Vec<Arc<dyn EntityBase>> {
        let seq_before = self.move_seq.load(Ordering::Acquire);
        let mut slots = Vec::new();
        for chunk in chunks {
            let col = [chunk.x, chunk.y];
            let shard = self.column_shards[column_shard(col)]
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(members) = shard.get(&col) {
                slots.extend(members.iter().copied());
            }
        }
        if self.column_oversized_len.load(Ordering::Acquire) > 0 {
            slots.extend(
                self.column_oversized
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .iter()
                    .copied(),
            );
        }
        let seq_after = self.move_seq.load(Ordering::Acquire);
        if !self.collect_moved_slots(seq_before, seq_after, &mut slots, |slot| {
            self.entities[*slot].is_some()
        }) {
            slots = (0..self.entities.len())
                .filter(|&slot| self.entities[slot].is_some())
                .collect();
        }
        slots.sort_unstable();
        slots.dedup();
        slots
            .into_iter()
            .filter_map(|slot| self.entities[slot].as_ref().and_then(Weak::upgrade))
            .filter(|entity| chunks.contains(&entity.get_entity().chunk_pos.load()))
            .collect()
    }
}

// Positions change before bounds. Count starts and finishes separately because moves can overlap.
#[derive(Default)]
struct PlayerMoves {
    started: AtomicU64,
    finished: AtomicU64,
}

impl PlayerMoves {
    fn stable_revision(&self) -> Option<u64> {
        let finished = self.finished.load(Ordering::Acquire);
        (self.started.load(Ordering::Acquire) == finished).then_some(finished)
    }
}

struct PlayerMoveGuard<'a>(&'a PlayerMoves);

impl Drop for PlayerMoveGuard<'_> {
    fn drop(&mut self) {
        self.0.finished.fetch_add(1, Ordering::Release);
    }
}

// Cache intersections per cell so distant groups can reuse their own results.
#[derive(Default)]
struct PlayerCell {
    members: Vec<usize>,
    overlap: Mutex<Option<Arc<PlayerOverlap>>>,
}

struct PlayerOverlap {
    area: BoundingBox,
    revision: u64,
    slots: Box<[usize]>,
    common_xz: AtomicCell<Option<(u64, u64, [f64; 2])>>,
}

enum PlayerSlots {
    Local(Vec<usize>),
    Shared(Arc<PlayerOverlap>),
}

impl PlayerSlots {
    fn slice(&self) -> &[usize] {
        match self {
            Self::Local(slots) => slots,
            Self::Shared(overlap) => &overlap.slots,
        }
    }
}

pub struct PlayerRefs<'a> {
    players: &'a [Arc<Player>],
    moves: &'a PlayerMoves,
    slots: PlayerSlots,
}

impl PlayerRefs<'_> {
    pub(crate) fn share_horizontal_position(
        &self,
        pos: Vector3<f64>,
        plugin_generation: Option<u64>,
    ) -> bool {
        let target = [pos.x, pos.z];
        let scan = || {
            self.iter().all(|player| {
                let other = player.position();
                [other.x, other.z] == target
            })
        };
        let Some(generation) = plugin_generation else {
            return scan();
        };
        let PlayerSlots::Shared(overlap) = &self.slots else {
            return scan();
        };
        let Some(revision) = self.moves.stable_revision() else {
            return scan();
        };
        if let Some((seen, cached_generation, xz)) = overlap.common_xz.load()
            && seen == revision
            && cached_generation == generation
        {
            return xz == target;
        }
        if !scan() {
            return false;
        }
        // A player who changed dimensions now reports moves to a different index.
        if self.iter().all(|player| {
            std::ptr::eq(
                self.moves,
                &raw const player.get_entity().world.load().entity_index.moves,
            )
        }) && self.moves.stable_revision() == Some(revision)
        {
            overlap
                .common_xz
                .store(Some((revision, generation, target)));
        }
        true
    }

    pub(crate) fn iter(&self) -> impl ExactSizeIterator<Item = &Arc<Player>> {
        self.slots
            .slice()
            .iter()
            .map(move |&slot| &self.players[slot])
    }
}

#[derive(Default)]
struct PlayerIndex {
    revision: AtomicU64,
    positions: Option<PlayerPositions>,
    registry: Weak<PlayerRegistry>,
    slots: FxHashMap<i32, usize>,
    uuids: FxHashMap<Uuid, usize>,
    fine_ranges: Vec<Option<ColumnRange>>,
    coarse_ranges: Vec<Option<ColumnRange>>,
    bounds: Vec<AtomicCell<BoundingBox>>,
    fine_cells: FxHashMap<Column, PlayerCell>,
    fine_oversized: Vec<usize>,
    coarse_cells: FxHashMap<Column, PlayerCell>,
    coarse_oversized: Vec<usize>,
    watched_regions: FxHashMap<Column, Vec<usize>>,
    watched_region_of: Vec<Column>,
    watched_vd: Vec<u8>,
    max_view_distance: i32,
}

impl PlayerIndex {
    fn matches(&self, registry: &Arc<PlayerRegistry>) -> bool {
        self.registry.as_ptr() == Arc::as_ptr(registry)
    }

    fn fine_range(area: &BoundingBox) -> Option<ColumnRange> {
        ColumnRange::of(area, PLAYER_FINE_CELL_SIZE)
            .filter(|range| range.count() <= MAX_ENTITY_COLUMNS)
    }

    fn coarse_range(area: &BoundingBox) -> Option<ColumnRange> {
        ColumnRange::of(area, PLAYER_COARSE_CELL_SIZE)
            .filter(|range| range.count() <= MAX_ENTITY_COLUMNS)
    }

    const fn watched_region(center: Vector2<i32>) -> Column {
        [center.x >> 4, center.y >> 4]
    }

    fn rebuild(&mut self, registry: &Arc<PlayerRegistry>) {
        self.slots.clear();
        self.uuids.clear();
        self.fine_ranges.clear();
        self.coarse_ranges.clear();
        self.fine_cells.clear();
        self.fine_oversized.clear();
        self.coarse_cells.clear();
        self.coarse_oversized.clear();
        self.bounds.clear();
        self.watched_regions.clear();
        self.watched_region_of.clear();
        self.watched_vd.clear();
        self.max_view_distance = 0;
        for (slot, player) in registry.iter().enumerate() {
            let entity = player.get_entity();
            self.slots.insert(entity.entity_id, slot);
            self.uuids.entry(player.gameprofile.id).or_insert(slot);
            let bounds = entity.bounding_box.load();
            self.bounds.push(AtomicCell::new(bounds));
            let fine = Self::fine_range(&bounds);
            self.fine_ranges.push(fine);
            Self::insert_into(&mut self.fine_cells, &mut self.fine_oversized, slot, fine);
            let coarse = Self::coarse_range(&bounds);
            self.coarse_ranges.push(coarse);
            Self::insert_into(
                &mut self.coarse_cells,
                &mut self.coarse_oversized,
                slot,
                coarse,
            );
            let watched = player.watched_section.load();
            let region = Self::watched_region(watched.center);
            let vd = watched.view_distance.get();
            self.watched_region_of.push(region);
            self.watched_vd.push(vd);
            self.watched_regions.entry(region).or_default().push(slot);
            self.max_view_distance = self.max_view_distance.max(i32::from(vd));
        }
        self.positions = (registry.len() >= MIN_PLAYERS_TO_SORT).then(|| {
            PlayerPositions::new(registry.iter().map(|player| player.get_entity().pos.load()))
        });
        self.registry = Arc::downgrade(registry);
    }

    fn update_watched_section(
        &mut self,
        entity_id: i32,
        watched: pumpkin_world::cylindrical_chunk_iterator::Cylindrical,
    ) {
        let Some(&slot) = self.slots.get(&entity_id) else {
            return;
        };
        let next_region = Self::watched_region(watched.center);
        let prev_region = self.watched_region_of[slot];
        if prev_region != next_region {
            if let std::collections::hash_map::Entry::Occupied(mut entry) =
                self.watched_regions.entry(prev_region)
            {
                entry.get_mut().retain(|member| *member != slot);
                if entry.get().is_empty() {
                    entry.remove();
                }
            }
            self.watched_region_of[slot] = next_region;
            self.watched_regions
                .entry(next_region)
                .or_default()
                .push(slot);
        }
        let next_vd = watched.view_distance.get();
        let prev_vd = self.watched_vd[slot];
        if prev_vd != next_vd {
            self.watched_vd[slot] = next_vd;
            if i32::from(next_vd) > self.max_view_distance {
                self.max_view_distance = i32::from(next_vd);
            } else if i32::from(prev_vd) == self.max_view_distance {
                self.max_view_distance = self.watched_vd.iter().copied().max().map_or(0, i32::from);
            }
        }
    }

    fn watcher_candidates(&self, chunk_pos: Vector2<i32>) -> Vec<usize> {
        let radius = (self.max_view_distance + 15) / 16 + 1;
        let rx = chunk_pos.x >> 4;
        let rz = chunk_pos.y >> 4;
        let mut slots = Vec::new();
        for dx in -radius..=radius {
            for dz in -radius..=radius {
                if let Some(members) = self.watched_regions.get(&[rx + dx, rz + dz]) {
                    slots.extend(members.iter().copied());
                }
            }
        }
        slots.sort_unstable();
        slots
    }

    fn insert_into(
        cells: &mut FxHashMap<Column, PlayerCell>,
        oversized: &mut Vec<usize>,
        slot: usize,
        range: Option<ColumnRange>,
    ) {
        if let Some(range) = range {
            for cell in range.columns() {
                cells.entry(cell).or_default().members.push(slot);
            }
        } else {
            oversized.push(slot);
        }
    }

    fn remove_from(
        cells: &mut FxHashMap<Column, PlayerCell>,
        oversized: &mut Vec<usize>,
        slot: usize,
        previous: Option<ColumnRange>,
    ) {
        if let Some(previous) = previous {
            for cell in previous.columns() {
                if let std::collections::hash_map::Entry::Occupied(mut entry) = cells.entry(cell) {
                    let old = entry.get_mut();
                    old.overlap = Mutex::default();
                    old.members.retain(|member| *member != slot);
                    if old.members.is_empty() {
                        entry.remove();
                    }
                }
            }
        } else {
            oversized.retain(|member| *member != slot);
        }
    }

    fn update_position_in_cell(&self, slot: usize) -> bool {
        let Some(positions) = &self.positions else {
            return true;
        };
        self.registry.upgrade().is_none_or(|players| {
            positions.update_in_cell(slot, players[slot].get_entity().pos.load())
        })
    }

    fn update(&mut self, entity_id: i32, area: &BoundingBox) {
        let Some(&slot) = self.slots.get(&entity_id) else {
            return;
        };
        if let Some(positions) = &mut self.positions
            && let Some(players) = self.registry.upgrade()
        {
            positions.update(slot, players[slot].get_entity().pos.load());
        }
        self.set_bounds(slot, *area);
        let next_fine = Self::fine_range(area);
        let prev_fine = self.fine_ranges[slot];
        if prev_fine != next_fine {
            Self::remove_from(
                &mut self.fine_cells,
                &mut self.fine_oversized,
                slot,
                prev_fine,
            );
            self.fine_ranges[slot] = next_fine;
            Self::insert_into(
                &mut self.fine_cells,
                &mut self.fine_oversized,
                slot,
                next_fine,
            );
        }
        let next_coarse = Self::coarse_range(area);
        let prev_coarse = self.coarse_ranges[slot];
        if prev_coarse != next_coarse {
            Self::remove_from(
                &mut self.coarse_cells,
                &mut self.coarse_oversized,
                slot,
                prev_coarse,
            );
            self.coarse_ranges[slot] = next_coarse;
            Self::insert_into(
                &mut self.coarse_cells,
                &mut self.coarse_oversized,
                slot,
                next_coarse,
            );
        }
    }

    fn set_bounds(&self, slot: usize, area: BoundingBox) {
        self.bounds[slot].store(area);
        // Moving within a cell can still change which players overlap.
        if self.bounds.len() >= MIN_PLAYERS_TO_SORT {
            self.revision.fetch_add(1, Ordering::Release);
        }
    }

    fn intersecting_slots(&self, area: BoundingBox) -> PlayerSlots {
        let revision = self.revision.load(Ordering::Acquire);
        let cell = Self::fine_range(&area).and_then(|range| self.fine_cells.get(&range.min));
        if self.bounds.len() >= MIN_PLAYERS_TO_SORT
            && let Some(cell) = cell
            && let Ok(cached) = cell.overlap.try_lock()
            && let Some(previous) = cached.as_ref()
            && previous.revision == revision
            && previous.area.min == area.min
            && previous.area.max == area.max
        {
            return PlayerSlots::Shared(previous.clone());
        }

        let mut slots = self.candidates(&area);
        slots.retain(|&slot| self.intersects(slot, &area));
        // Limit the cache to the cell's size. A single large box can cover the entire roster.
        if slots.len() >= MIN_PLAYERS_TO_SORT
            && let Some(cell) = cell
            && slots.len() <= cell.members.len()
            && self.revision.load(Ordering::Acquire) == revision
            && let Ok(mut cached) = cell.overlap.try_lock()
        {
            let overlap = Arc::new(PlayerOverlap {
                area,
                revision,
                slots: slots.into_boxed_slice(),
                common_xz: AtomicCell::new(None),
            });
            *cached = Some(overlap.clone());
            return PlayerSlots::Shared(overlap);
        }
        PlayerSlots::Local(slots)
    }

    fn intersects(&self, slot: usize, area: &BoundingBox) -> bool {
        area.intersects(&self.bounds[slot].load())
    }

    fn collect_from_grid(
        &self,
        cells: &FxHashMap<Column, PlayerCell>,
        oversized: &[usize],
        range: ColumnRange,
    ) -> Vec<usize> {
        const WORD_BITS: usize = u64::BITS as usize;
        if oversized.is_empty() && range.count() == 1 {
            let mut slots = cells
                .get(&range.min)
                .map_or_else(Vec::new, |cell| cell.members.clone());
            if slots.len() > 1 {
                slots.sort_unstable();
            }
            return slots;
        }
        let mut slots: Vec<usize> = oversized.to_vec();
        if range.count() <= cells.len() as u64 {
            for cell in range.columns() {
                if let Some(bucket) = cells.get(&cell) {
                    slots.extend_from_slice(&bucket.members);
                }
            }
        } else {
            for (&cell, bucket) in cells {
                if range.contains(cell) {
                    slots.extend_from_slice(&bucket.members);
                }
            }
        }
        // A bit per slot removes duplicates and preserves roster order without sorting.
        let words = self.bounds.len().div_ceil(WORD_BITS);
        if slots.len() >= MIN_PLAYERS_TO_SORT.max(words) {
            let mut seen = vec![0u64; words];
            for &slot in &slots {
                seen[slot / WORD_BITS] |= 1 << (slot % WORD_BITS);
            }
            slots.clear();
            for (word, mut bits) in seen.into_iter().enumerate() {
                while bits != 0 {
                    slots.push(word * WORD_BITS + bits.trailing_zeros() as usize);
                    bits &= bits - 1;
                }
            }
        } else {
            slots.sort_unstable();
            slots.dedup();
        }
        slots
    }

    fn candidates_xz(&self, min_x: f64, max_x: f64, min_z: f64, max_z: f64) -> Vec<usize> {
        if let Some(fine_range) =
            ColumnRange::of_xz(min_x, max_x, min_z, max_z, PLAYER_FINE_CELL_SIZE)
            && fine_range.count() <= SMALL_QUERY_CELL_LIMIT
        {
            return self.collect_from_grid(&self.fine_cells, &self.fine_oversized, fine_range);
        }
        let Some(range) = ColumnRange::of_xz(min_x, max_x, min_z, max_z, PLAYER_COARSE_CELL_SIZE)
        else {
            return (0..self.bounds.len()).collect();
        };
        self.collect_from_grid(&self.coarse_cells, &self.coarse_oversized, range)
    }

    fn candidates(&self, area: &BoundingBox) -> Vec<usize> {
        if !area.min.y.is_finite() || !area.max.y.is_finite() || area.min.y > area.max.y {
            return (0..self.bounds.len()).collect();
        }
        self.candidates_xz(area.min.x, area.max.x, area.min.z, area.max.z)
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

/// Spatial index for the world's players and other entities.
pub struct EntityIndex {
    regions: Arc<RegionDirectory>,
    inner: RwLock<Index>,
    players: RwLock<PlayerIndex>,
    moves: PlayerMoves,
    pending_uuids: Mutex<FxHashSet<Uuid>>,
}

impl EntityIndex {
    pub fn new(regions: Arc<RegionDirectory>) -> Self {
        Self {
            regions,
            inner: RwLock::default(),
            players: RwLock::default(),
            moves: PlayerMoves::default(),
            pending_uuids: Mutex::default(),
        }
    }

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

    /// Incrementally tracks a newly appended entity (called under `EntityRegistry::live`).
    pub(super) fn extract_push_meta(entity: &dyn EntityBase) -> (bool, Vec<Weak<dyn EntityBase>>) {
        Index::extract_entity_meta(entity)
    }

    pub(super) fn on_registry_push(
        &self,
        expected_gen: u64,
        next_gen: u64,
        entity: &Arc<dyn EntityBase>,
        is_listener: bool,
        sub_parts: Vec<Weak<dyn EntityBase>>,
    ) {
        let mut index = self
            .inner
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if index.synced_gen == expected_gen {
            index.push_entity_with_meta(entity, is_listener, sub_parts);
            index.synced_gen = next_gen;
        }
    }

    /// Incrementally removes a batch of entities under one write lock.
    pub(super) fn on_registry_remove_batch(
        &self,
        expected_gen: u64,
        next_gen: u64,
        removed: &[Arc<dyn EntityBase>],
    ) {
        let mut index = self
            .inner
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if index.synced_gen == expected_gen {
            for entity in removed {
                index.remove_entity(entity.get_entity());
            }
            if index.entities.len() >= COMPACT_MIN_SLOTS
                && index.tombstones * 2 >= index.entities.len()
            {
                index.compact_in_place();
            }
            index.synced_gen = next_gen;
        }
    }

    /// Rebuilds the index from live entities (called under `EntityRegistry::live`).
    pub(super) fn rebuild_from_iter<'a>(
        &self,
        generation: u64,
        entities: impl Iterator<Item = &'a Arc<dyn EntityBase>>,
    ) {
        let mut index = self
            .inner
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if index.synced_gen != generation {
            index.rebuild_from_iter(generation, entities);
        }
    }

    fn with_index<T>(&self, registry: &EntityRegistry, query: impl FnOnce(&Index) -> T) -> T {
        loop {
            let index = self
                .inner
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if index.synced_gen == registry.live_gen() {
                return query(&index);
            }
            drop(index);
            registry.sync_index(self);
        }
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

    pub fn query_registered(
        &self,
        registry: &EntityRegistry,
        area: BoundingBox,
    ) -> impl Iterator<Item = Arc<dyn EntityBase>> + use<> {
        let entities = self.with_index(registry, |index| {
            index.intersecting_entities(&area, |_| true)
        });
        entities.into_iter()
    }

    pub fn query(
        &self,
        registry: &EntityRegistry,
        area: BoundingBox,
    ) -> impl Iterator<Item = Arc<dyn EntityBase>> + use<> {
        let (entities, parts) = self.with_index(registry, |index| {
            let entities = index.intersecting_entities(&area, |_| true);
            let parts: Vec<_> = index
                .parts
                .iter()
                .filter_map(|(_, weak)| weak.upgrade())
                .filter(|part| part.get_entity().bounding_box.load().intersects(&area))
                .collect();
            (entities, parts)
        });
        entities.into_iter().chain(parts)
    }

    pub(in crate::world) fn part_by_id(
        &self,
        registry: &EntityRegistry,
        id: i32,
    ) -> Option<Arc<dyn EntityBase>> {
        self.with_index(registry, |index| {
            index
                .parts
                .iter()
                .filter_map(|(_, weak)| weak.upgrade())
                .find(|part| part.get_entity().entity_id == id)
        })
    }

    /// Like [`Self::query_registered`], limited to entity types that pass `matches`.
    /// Evaluates `matches` after releasing all index locks so callers cannot invert lock order.
    pub fn query_types<F: Fn(&'static EntityType) -> bool>(
        &self,
        registry: &EntityRegistry,
        area: BoundingBox,
        matches: F,
    ) -> impl Iterator<Item = Arc<dyn EntityBase>> + use<F> {
        self.query_registered(registry, area)
            .filter(move |entity| matches(entity.get_entity().entity_type))
    }

    /// Internal fast path for pure `&'static EntityType` predicates that never acquire locks.
    pub(crate) fn query_types_pure<F: Fn(&'static EntityType) -> bool>(
        &self,
        registry: &EntityRegistry,
        area: BoundingBox,
        matches: F,
    ) -> impl Iterator<Item = Arc<dyn EntityBase>> + use<F> {
        let entities = self.with_index(registry, |index| {
            index.intersecting_entities(&area, matches)
        });
        entities.into_iter()
    }

    /// Non-player entities currently in any of `chunks`, in list order.
    pub fn query_in_chunks(
        &self,
        registry: &EntityRegistry,
        chunks: &FxHashSet<Vector2<i32>>,
    ) -> Vec<Arc<dyn EntityBase>> {
        if chunks.is_empty() {
            return Vec::new();
        }
        self.with_index(registry, |index| index.entities_in_chunks(chunks))
    }

    fn with_positions<T>(
        &self,
        registry: &Arc<PlayerRegistry>,
        query: impl FnOnce(Option<&PlayerPositions>) -> T,
    ) -> T {
        if registry.len() < MIN_PLAYERS_TO_SORT {
            return query(None);
        }
        self.with_players(registry, |index| query(index.positions.as_ref()))
    }

    pub(in crate::world) fn nearby_players(
        &self,
        registry: &Arc<PlayerRegistry>,
        pos: Vector3<f64>,
        radius: f64,
    ) -> Vec<Arc<Player>> {
        if registry.len() < MIN_PLAYERS_TO_SORT {
            return registry
                .iter()
                .filter(|player| {
                    player.get_entity().pos.load().squared_distance_to_vec(&pos) <= radius * radius
                })
                .cloned()
                .collect();
        }
        let mut slots: Vec<_> = self.with_players(registry, |index| {
            index
                .positions
                .iter()
                .flat_map(|positions| positions.nearby(pos, radius))
                .map(|(slot, _)| slot)
                .collect()
        });
        // Predicates and equal-distance ties follow the world's player list.
        slots.sort_unstable();
        slots
            .into_iter()
            .map(|slot| registry[slot].clone())
            .collect()
    }

    pub(in crate::world) fn nearby_player_slot(
        &self,
        registry: &Arc<PlayerRegistry>,
        pos: Vector3<f64>,
        radius: f64,
    ) -> Option<usize> {
        self.with_positions(registry, |positions| {
            if let Some(positions) = positions {
                return positions.nearby(pos, radius).next().map(|(slot, _)| slot);
            }
            registry.iter().position(|player| {
                player.get_entity().pos.load().squared_distance_to_vec(&pos) <= radius * radius
            })
        })
    }

    pub(in crate::world) fn has_nearby_alive_player(
        &self,
        registry: &Arc<PlayerRegistry>,
        pos: Vector3<f64>,
        range: f64,
    ) -> bool {
        let alive = |player: &Arc<Player>| !player.is_spectator() && player.get_entity().is_alive();
        if range < 0.0 {
            return registry.iter().any(alive);
        }
        self.with_positions(registry, |positions| {
            if let Some(positions) = positions {
                return positions
                    .nearby(pos, range)
                    .any(|(slot, distance)| distance < range * range && alive(&registry[slot]));
            }
            registry.iter().any(|player| {
                alive(player)
                    && player.get_entity().pos.load().squared_distance_to_vec(&pos) < range * range
            })
        })
    }

    pub(in crate::world) fn nearest_player_distance_sq(
        &self,
        registry: &Arc<PlayerRegistry>,
        pos: Vector3<f64>,
    ) -> Option<f64> {
        self.with_positions(registry, |positions| {
            if let Some(positions) = positions {
                return positions.nearest(pos, |slot| !registry[slot].is_spectator());
            }
            let mut best = f64::MAX;
            for player in registry.iter() {
                if !player.is_spectator() {
                    best = best.min(player.get_entity().pos.load().squared_distance_to_vec(&pos));
                }
            }
            (best < f64::MAX).then_some(best)
        })
    }

    pub fn query_players<'a>(
        &self,
        registry: &'a Arc<PlayerRegistry>,
        area: BoundingBox,
    ) -> impl Iterator<Item = Arc<Player>> + use<'a> {
        let slots = self.player_refs(registry, area).slots;
        (0..slots.slice().len()).map(move |i| registry[slots.slice()[i]].clone())
    }

    pub(crate) fn begin_player_move(&self) -> impl Drop + '_ {
        self.moves.started.fetch_add(1, Ordering::AcqRel);
        PlayerMoveGuard(&self.moves)
    }

    pub(crate) fn player_refs<'a>(
        &'a self,
        registry: &'a Arc<PlayerRegistry>,
        area: BoundingBox,
    ) -> PlayerRefs<'a> {
        let slots = if registry.is_empty() {
            PlayerSlots::Local(Vec::new())
        } else {
            self.with_players(registry, |index| index.intersecting_slots(area))
        };
        PlayerRefs {
            players: registry,
            moves: &self.moves,
            slots,
        }
    }

    /// Calls `visit` for every player whose coarse XZ cell overlaps `[min_x..=max_x, min_z..=max_z]`.
    pub fn for_each_player_in_xz(
        &self,
        registry: &Arc<PlayerRegistry>,
        min_x: f64,
        max_x: f64,
        min_z: f64,
        max_z: f64,
        mut visit: impl FnMut(&Arc<Player>),
    ) {
        self.for_each_player_slot_in_xz(registry, min_x, max_x, min_z, max_z, |_, player| {
            visit(player);
        });
    }

    /// Like [`Self::for_each_player_in_xz`], also passing the player's registry slot.
    pub fn for_each_player_slot_in_xz(
        &self,
        registry: &Arc<PlayerRegistry>,
        min_x: f64,
        max_x: f64,
        min_z: f64,
        max_z: f64,
        mut visit: impl FnMut(usize, &Arc<Player>),
    ) {
        if registry.is_empty() {
            return;
        }
        let slots = self.with_players(registry, |index| {
            index.candidates_xz(min_x, max_x, min_z, max_z)
        });
        for slot in slots {
            visit(slot, &registry[slot]);
        }
    }

    /// Calls `visit` for every player whose `watched_section` contains `chunk_pos`, in list order.
    pub fn for_each_chunk_watcher(
        &self,
        registry: &Arc<PlayerRegistry>,
        chunk_pos: Vector2<i32>,
        mut visit: impl FnMut(&Arc<Player>),
    ) {
        if registry.is_empty() {
            return;
        }
        let slots = self.with_players(registry, |index| index.watcher_candidates(chunk_pos));
        for slot in slots {
            let player = &registry[slot];
            if player
                .watched_section
                .load()
                .is_within_distance(chunk_pos.x, chunk_pos.y)
            {
                visit(player);
            }
        }
    }

    /// Updates a player's `watched_section` and keeps the watcher region index current.
    pub fn set_player_watched_section(
        &self,
        entity_id: i32,
        cell: &AtomicCell<pumpkin_world::cylindrical_chunk_iterator::Cylindrical>,
        watched: pumpkin_world::cylindrical_chunk_iterator::Cylindrical,
    ) {
        let index = self
            .players
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let next_region = PlayerIndex::watched_region(watched.center);
        let next_vd = watched.view_distance.get();
        match index.slots.get(&entity_id) {
            None => {
                cell.store(watched);
                return;
            }
            Some(&slot)
                if index.watched_region_of[slot] == next_region
                    && index.watched_vd[slot] == next_vd =>
            {
                cell.store(watched);
                return;
            }
            Some(_) => {}
        }
        drop(index);
        let mut index = self
            .players
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        index.update_watched_section(entity_id, watched);
        cell.store(watched);
    }

    /// Mobs with game event listeners whose body overlaps `area`, in list order.
    pub fn listeners(
        &self,
        registry: &EntityRegistry,
        area: BoundingBox,
    ) -> impl Iterator<Item = Arc<dyn EntityBase>> + use<> {
        let entities: Vec<_> = self.with_index(registry, |index| {
            index
                .listeners
                .iter()
                .copied()
                .filter(|&slot| index.intersects(slot, &area))
                .filter_map(|slot| index.entities[slot].as_ref().and_then(Weak::upgrade))
                .collect()
        });
        entities.into_iter()
    }

    pub fn by_id(&self, registry: &EntityRegistry, id: i32) -> Option<Arc<dyn EntityBase>> {
        self.with_index(registry, |index| {
            let slot = *index.slots.get(&id)?;
            index.entities[slot].as_ref().and_then(Weak::upgrade)
        })
    }

    /// The first entity with `uuid` in registry order, without a scan.
    pub fn by_uuid(&self, registry: &EntityRegistry, uuid: Uuid) -> Option<Arc<dyn EntityBase>> {
        self.with_index(registry, |index| {
            let slot = *index.uuids.get(&uuid)?;
            index.entities[slot].as_ref().and_then(Weak::upgrade)
        })
    }

    pub fn has_uuid(&self, registry: &EntityRegistry, uuid: Uuid) -> bool {
        self.with_index(registry, |index| index.uuids.contains_key(&uuid))
    }

    pub fn has_player_uuid(&self, registry: &Arc<PlayerRegistry>, uuid: Uuid) -> bool {
        self.with_players(registry, |index| index.uuids.contains_key(&uuid))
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
        self.regions
            .update_member_bounds(RegionMember::Entity(entity_id), &area);
        let index = self
            .inner
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        index.update_bounds(entity_id, bounds, area);
    }

    pub fn set_player_bounds(
        &self,
        entity_id: i32,
        bounds: &AtomicCell<BoundingBox>,
        area: BoundingBox,
    ) {
        self.regions
            .update_member_bounds(RegionMember::Player(entity_id), &area);
        let index = self
            .players
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let next_fine = PlayerIndex::fine_range(&area);
        let next_coarse = PlayerIndex::coarse_range(&area);
        match index.slots.get(&entity_id) {
            None => {
                bounds.store(area);
                return;
            }
            Some(&slot)
                if index.fine_ranges[slot] == next_fine
                    && index.coarse_ranges[slot] == next_coarse
                    && index.update_position_in_cell(slot) =>
            {
                index.set_bounds(slot, area);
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

    fn ids(world: &crate::world::World, area: &BoundingBox) -> Vec<i32> {
        world
            .get_entities_at_box(area)
            .iter()
            .map(|entity| entity.get_entity().entity_id)
            .collect()
    }

    #[tokio::test]
    async fn crowded_box_queries_keep_order_and_refresh_after_a_move_inside_one_cell()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::ai::test_support;
        use pumpkin_data::dimension::Dimension;

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let mut players = Vec::new();
        // These players span two cells and more than one mask word.
        for i in 0usize..68 {
            let (player, peer) =
                test_support::java_sound_recipient(&server, &world, &format!("Overlap{i}"))?;
            let x = if i <= 64 && i.is_multiple_of(2) {
                1.0
            } else {
                9.0
            };
            player.get_entity().set_pos(Vector3::new(x, 65.0, 4.0));
            players.push((player, peer));
        }
        let roster = world.players.load_full();
        let area = players[0].0.get_entity().bounding_box.load();
        let ids =
            |matches: Vec<Arc<Player>>| matches.iter().map(|p| p.entity_id()).collect::<Vec<_>>();
        let expected: Vec<_> = players[..=64]
            .iter()
            .step_by(2)
            .map(|(p, _)| p.entity_id())
            .collect();
        let initial = world.entity_index.player_refs(&roster, area);
        let other_area = players[1].0.get_entity().bounding_box.load();
        let others = world.entity_index.player_refs(&roster, other_area);
        assert_eq!(others.iter().len(), 35);
        let repeated = world.entity_index.player_refs(&roster, area);
        assert!(std::ptr::eq(initial.slots.slice(), repeated.slots.slice()));
        assert_eq!(ids(world.get_players_at_box(&area)), expected);
        let start = players[0].0.position();
        assert!(initial.share_horizontal_position(start, Some(0)));
        assert!(repeated.share_horizontal_position(start, Some(0)));
        let direct = &players[2].0.get_entity().pos;
        direct.store(start + Vector3::new(0.25, 0.0, 0.0));
        assert!(!repeated.share_horizontal_position(start, None));
        direct.store(start);
        players[2]
            .0
            .get_entity()
            .set_pos(start + Vector3::new(0.125, 0.0, 0.0));
        assert!(!repeated.share_horizontal_position(start, Some(0)));
        assert_eq!(ids(world.get_players_at_box(&area)), expected);
        players[0]
            .0
            .get_entity()
            .set_pos(Vector3::new(2.0, 65.0, 4.0));
        assert_eq!(ids(world.get_players_at_box(&area)), expected[1..]);
        let reversed = Arc::new(roster.iter().rev().cloned().collect());
        assert!(
            world
                .entity_index
                .query_players(&reversed, area)
                .map(|p| p.entity_id())
                .eq(expected[1..].iter().rev().copied())
        );
        assert!(initial.iter().map(|p| p.entity_id()).eq(expected));
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn player_distance_queries_follow_moves_across_cell_boundaries()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::ai::test_support;
        use pumpkin_data::dimension::Dimension;
        use pumpkin_util::GameMode;

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let mut players = Vec::new();
        for i in 0..MIN_PLAYERS_TO_SORT {
            let (player, peer) =
                test_support::java_sound_recipient(&server, &world, &format!("P{i}"))?;
            player
                .get_entity()
                .set_pos(Vector3::new(0.0, 64.0, 32.0 + i as f64));
            players.push((player, peer));
        }
        let first = &players[0].0;
        let second = &players[1].0;
        let center = Vector3::new(0.0, 64.0, -4.0);
        assert!(!world.has_nearby_player(center, 1.0));

        // The player's feet cross the cell boundary while its body still spans both cells.
        first.get_entity().set_pos(Vector3::new(0.0, 64.0, -4.125));
        assert_eq!(world.nearest_player_distance_sq(center), Some(0.015625));
        first.get_entity().set_pos(Vector3::new(0.0, 64.0, -3.875));
        second.get_entity().set_pos(Vector3::new(0.0, 64.0, -4.125));
        assert!(world.has_nearby_player(first.position(), 0.0));
        assert!(!world.has_nearby_alive_player(center, 0.125));
        let nearby = world.get_nearby_players(center, 0.125);
        assert_eq!(nearby.len(), 2);
        assert!(Arc::ptr_eq(&nearby[0], first));
        assert!(Arc::ptr_eq(&nearby[1], second));

        second.get_entity().set_pos(Vector3::new(0.0, 64.0, -4.5));
        first.gamemode.store(GameMode::Spectator);
        assert_eq!(world.nearest_player_distance_sq(center), Some(0.25));

        for (player, _) in &players {
            player.get_entity().set_pos(center);
        }
        players[2]
            .0
            .get_entity()
            .set_pos(center + Vector3::new(1.0, 0.0, 0.0));
        let matches = world.get_players_at_box(&first.get_entity().bounding_box.load());
        let expected = players[..2]
            .iter()
            .chain(&players[3..])
            .map(|(p, _)| p.entity_id());
        assert!(matches.iter().map(|p| p.entity_id()).eq(expected));
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn player_pushes_see_direct_position_writes_after_plugin_unload()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::ai::test_support;
        use pumpkin_data::dimension::Dimension;

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let mut players = Vec::new();
        for i in 0..MIN_PLAYERS_TO_SORT {
            players.push(test_support::java_sound_recipient(
                &server,
                &world,
                &format!("Overlap{i}"),
            )?);
        }
        let pusher = &players[0].0;
        pusher.abilities.lock().unwrap().invulnerable = true;
        pusher.push_entities();

        server.plugin_manager.load_test_plugin(&server).await?;
        let target = players[1].0.get_entity();
        target
            .pos
            .store(pusher.position() + Vector3::new(0.25, 0.0, 0.0));
        server.plugin_manager.unload_plugin("regional").await?;
        assert!(!server.plugin_manager.has_loaded_plugins());
        pusher.push_entities();
        assert!(target.push_impulse.load().x > 0.0);
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn player_queries_keep_their_snapshot_when_the_last_player_leaves()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::ai::test_support;
        use pumpkin_data::dimension::Dimension;

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let area = BoundingBox::new(Vector3::new(0.0, 63.0, 0.0), Vector3::new(2.0, 66.0, 2.0));
        assert!(world.get_players_at_box(&area).is_empty());

        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Alex")?;
        player.get_entity().set_pos(Vector3::new(1.0, 64.0, 1.0));
        let players = world.players.load();
        let mut matches = world.entity_index.query_players(&players, area);
        assert!(world.remove_player(&player, false).await.is_some());
        assert!(world.get_all_at_box(&area).is_empty());
        assert!(Arc::ptr_eq(&matches.next().unwrap(), &player));
        assert!(matches.next().is_none());
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn duplicate_uuid_preserves_first_live_slot() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let uuid = Uuid::new_v4();
        let cows = [0., 1., 2.].map(|x| {
            CowEntity::new(Entity::from_uuid(
                uuid,
                world.clone(),
                Vector3::new(x, 64., 0.),
                &EntityType::COW,
            )) as Arc<dyn EntityBase>
        });
        for cow in &cows {
            world.entities.push(cow, &world.entity_index);
        }
        for (removed, remaining) in [(1, 0), (0, 2)] {
            assert!(
                world
                    .entities
                    .remove_by_id(cows[removed].get_entity().entity_id, &world.entity_index)
            );
            let found = world.get_entity_by_uuid(uuid).ok_or("missing duplicate")?;
            assert!(Arc::ptr_eq(&found, &cows[remaining]));
        }
        Ok(())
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
}
