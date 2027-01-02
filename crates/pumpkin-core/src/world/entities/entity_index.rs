use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering, fence};
use std::sync::{Arc, Mutex, RwLock, Weak};

use crate::entity::atomic_math::{AtomicBBox, lock_seq};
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
const COLLISION_SCRATCH_MAX_CAP: usize = 8192;

thread_local! {
    static COLLISION_SLOTS_SCRATCH: std::cell::Cell<Vec<usize>> = const { std::cell::Cell::new(Vec::new()) };
    static SEEN_BITS_SCRATCH: std::cell::Cell<Vec<u64>> = const { std::cell::Cell::new(Vec::new()) };
}

fn dedup_slots_bitset(slots: &mut Vec<usize>, entity_len: usize) {
    if slots.len() <= 1 {
        return;
    }
    let words = entity_len.div_ceil(64);
    if words == 0 {
        slots.clear();
        return;
    }
    let mut bits = SEEN_BITS_SCRATCH.take();
    if bits.len() < words {
        bits.resize(words, 0);
    }
    let mut write = 0usize;
    for i in 0..slots.len() {
        let slot = slots[i];
        let w = slot >> 6;
        let mask = 1u64 << (slot & 63);
        if (bits[w] & mask) == 0 {
            bits[w] |= mask;
            slots[write] = slot;
            write += 1;
        }
    }
    slots.truncate(write);
    // Clear only the words we touched (O(unique slots) instead of O(entity_len)).
    for &slot in slots.iter() {
        bits[slot >> 6] = 0;
    }
    if bits.capacity() <= COLLISION_SCRATCH_MAX_CAP {
        SEEN_BITS_SCRATCH.set(bits);
    }
}

#[inline]
const fn move_log_tag(seq: u64) -> u64 {
    (seq & 0x7FFF_FFFF) + 1
}

#[inline]
const fn bbox_eq(a: &BoundingBox, b: &BoundingBox) -> bool {
    a.min.x.to_bits() == b.min.x.to_bits()
        && a.min.y.to_bits() == b.min.y.to_bits()
        && a.min.z.to_bits() == b.min.z.to_bits()
        && a.max.x.to_bits() == b.max.x.to_bits()
        && a.max.y.to_bits() == b.max.y.to_bits()
        && a.max.z.to_bits() == b.max.z.to_bits()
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

struct AtomicCellRange {
    seq: AtomicU64,
    present: AtomicBool,
    words: [AtomicU64; 3],
}

impl AtomicCellRange {
    #[inline]
    const fn pack(a: i32, b: i32) -> u64 {
        (a.cast_unsigned() as u64) | ((b.cast_unsigned() as u64) << 32)
    }

    #[inline]
    const fn unpack(word: u64) -> (i32, i32) {
        (
            (word as u32).cast_signed(),
            ((word >> 32) as u32).cast_signed(),
        )
    }

    fn new(range: Option<CellRange>) -> Self {
        let (present, words) = range.map_or((false, [0; 3]), |r| {
            (
                true,
                [
                    Self::pack(r.min[0], r.min[1]),
                    Self::pack(r.min[2], r.max[0]),
                    Self::pack(r.max[1], r.max[2]),
                ],
            )
        });
        Self {
            seq: AtomicU64::new(0),
            present: AtomicBool::new(present),
            words: words.map(AtomicU64::new),
        }
    }

    #[inline]
    fn load(&self) -> Option<CellRange> {
        loop {
            let s1 = self.seq.load(Ordering::Acquire);
            if s1 & 1 != 0 {
                std::hint::spin_loop();
                continue;
            }
            let present = self.present.load(Ordering::Relaxed);
            let w0 = self.words[0].load(Ordering::Relaxed);
            let w1 = self.words[1].load(Ordering::Relaxed);
            let w2 = self.words[2].load(Ordering::Relaxed);
            fence(Ordering::Acquire);
            if self.seq.load(Ordering::Relaxed) == s1 {
                if !present {
                    return None;
                }
                let (min_x, min_y) = Self::unpack(w0);
                let (min_z, max_x) = Self::unpack(w1);
                let (max_y, max_z) = Self::unpack(w2);
                return Some(CellRange {
                    min: [min_x, min_y, min_z],
                    max: [max_x, max_y, max_z],
                });
            }
        }
    }

    #[inline]
    fn store(&self, range: Option<CellRange>) {
        let s = lock_seq(&self.seq);
        if let Some(r) = range {
            self.present.store(true, Ordering::Relaxed);
            self.words[0].store(Self::pack(r.min[0], r.min[1]), Ordering::Relaxed);
            self.words[1].store(Self::pack(r.min[2], r.max[0]), Ordering::Relaxed);
            self.words[2].store(Self::pack(r.max[1], r.max[2]), Ordering::Relaxed);
        } else {
            self.present.store(false, Ordering::Relaxed);
        }
        self.seq.store(s.wrapping_add(2), Ordering::Release);
    }

    #[inline]
    fn swap(&self, range: Option<CellRange>) -> Option<CellRange> {
        let s = lock_seq(&self.seq);
        let prev = self.present.load(Ordering::Relaxed).then(|| {
            let (min_x, min_y) = Self::unpack(self.words[0].load(Ordering::Relaxed));
            let (min_z, max_x) = Self::unpack(self.words[1].load(Ordering::Relaxed));
            let (max_y, max_z) = Self::unpack(self.words[2].load(Ordering::Relaxed));
            CellRange {
                min: [min_x, min_y, min_z],
                max: [max_x, max_y, max_z],
            }
        });
        if let Some(r) = range {
            self.present.store(true, Ordering::Relaxed);
            self.words[0].store(Self::pack(r.min[0], r.min[1]), Ordering::Relaxed);
            self.words[1].store(Self::pack(r.min[2], r.max[0]), Ordering::Relaxed);
            self.words[2].store(Self::pack(r.max[1], r.max[2]), Ordering::Relaxed);
        } else {
            self.present.store(false, Ordering::Relaxed);
        }
        self.seq.store(s.wrapping_add(2), Ordering::Release);
        prev
    }
}

struct AtomicColumnRange {
    seq: AtomicU64,
    present: AtomicBool,
    words: [AtomicU64; 2],
}

impl AtomicColumnRange {
    fn new(range: Option<ColumnRange>) -> Self {
        let (present, words) = range.map_or((false, [0; 2]), |r| {
            (
                true,
                [
                    AtomicCellRange::pack(r.min[0], r.min[1]),
                    AtomicCellRange::pack(r.max[0], r.max[1]),
                ],
            )
        });
        Self {
            seq: AtomicU64::new(0),
            present: AtomicBool::new(present),
            words: words.map(AtomicU64::new),
        }
    }

    #[inline]
    fn load(&self) -> Option<ColumnRange> {
        loop {
            let s1 = self.seq.load(Ordering::Acquire);
            if s1 & 1 != 0 {
                std::hint::spin_loop();
                continue;
            }
            let present = self.present.load(Ordering::Relaxed);
            let w0 = self.words[0].load(Ordering::Relaxed);
            let w1 = self.words[1].load(Ordering::Relaxed);
            fence(Ordering::Acquire);
            if self.seq.load(Ordering::Relaxed) == s1 {
                if !present {
                    return None;
                }
                return Some(ColumnRange {
                    min: AtomicCellRange::unpack(w0).into(),
                    max: AtomicCellRange::unpack(w1).into(),
                });
            }
        }
    }

    #[inline]
    fn store(&self, range: Option<ColumnRange>) {
        let s = lock_seq(&self.seq);
        if let Some(r) = range {
            self.present.store(true, Ordering::Relaxed);
            self.words[0].store(AtomicCellRange::pack(r.min[0], r.min[1]), Ordering::Relaxed);
            self.words[1].store(AtomicCellRange::pack(r.max[0], r.max[1]), Ordering::Relaxed);
        } else {
            self.present.store(false, Ordering::Relaxed);
        }
        self.seq.store(s.wrapping_add(2), Ordering::Release);
    }

    #[inline]
    fn swap(&self, range: Option<ColumnRange>) -> Option<ColumnRange> {
        let s = lock_seq(&self.seq);
        let prev = self.present.load(Ordering::Relaxed).then(|| ColumnRange {
            min: AtomicCellRange::unpack(self.words[0].load(Ordering::Relaxed)).into(),
            max: AtomicCellRange::unpack(self.words[1].load(Ordering::Relaxed)).into(),
        });
        if let Some(r) = range {
            self.present.store(true, Ordering::Relaxed);
            self.words[0].store(AtomicCellRange::pack(r.min[0], r.min[1]), Ordering::Relaxed);
            self.words[1].store(AtomicCellRange::pack(r.max[0], r.max[1]), Ordering::Relaxed);
        } else {
            self.present.store(false, Ordering::Relaxed);
        }
        self.seq.store(s.wrapping_add(2), Ordering::Release);
        prev
    }
}

struct SlotBucket {
    slots: Vec<usize>,
    pos_map: Option<FxHashMap<usize, usize>>,
}

impl SlotBucket {
    const MAP_THRESHOLD: usize = 512;

    #[inline]
    fn with_first(slot: usize) -> Self {
        Self {
            slots: vec![slot],
            pos_map: None,
        }
    }

    #[inline]
    const fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    #[inline]
    fn iter(&self) -> std::slice::Iter<'_, usize> {
        self.slots.iter()
    }

    #[inline]
    fn push(&mut self, slot: usize) {
        let idx = self.slots.len();
        self.slots.push(slot);
        if let Some(map) = &mut self.pos_map {
            map.insert(slot, idx);
        } else if self.slots.len() > Self::MAP_THRESHOLD {
            let mut map = FxHashMap::with_capacity_and_hasher(
                self.slots.len() * 2,
                rustc_hash::FxBuildHasher,
            );
            for (i, &s) in self.slots.iter().enumerate() {
                map.insert(s, i);
            }
            self.pos_map = Some(map);
        }
    }

    #[inline]
    fn remove(&mut self, slot: usize) {
        if let Some(map) = &mut self.pos_map {
            if let Some(pos) = map.remove(&slot) {
                let last_idx = self.slots.len() - 1;
                self.slots.swap_remove(pos);
                if pos != last_idx {
                    let moved = self.slots[pos];
                    map.insert(moved, pos);
                }
            }
        } else if let Some(pos) = self.slots.iter().position(|&s| s == slot) {
            self.slots.swap_remove(pos);
        }
    }
}

/// Result of an explosion entity box query: `(non_player_entities, matched_players)`.
pub type ExplosionQueryResult = (Arc<Vec<Arc<dyn EntityBase>>>, Vec<Arc<Player>>);

/// Outcome of updating an entity's bounds in the spatial index.
enum BoundsUpdate {
    Unchanged,
    Changed(Option<BoundingBox>),
}

struct Index {
    synced_gen: u64,
    /// Monotonically-ordered tombstoned slots matching registry list order.
    entities: Vec<Option<Weak<dyn EntityBase>>>,
    tombstones: usize,
    slots: FxHashMap<i32, usize>,
    uuids: FxHashMap<Uuid, usize>,
    duplicate_uuids: FxHashMap<Uuid, BTreeSet<usize>>,
    ranges: Vec<AtomicCellRange>,
    column_ranges: Vec<AtomicColumnRange>,
    /// Copy of each entity's bounds, so exact tests skip the entity itself.
    bounds: Vec<AtomicBBox>,
    types: Vec<&'static EntityType>,
    /// Mobs with game event listeners, in list order.
    listeners: Vec<usize>,
    // Parts can extend beyond the parent box. Keep them out of ticking and saving.
    // Stored as `(owner_entity_id, part)` so removing an owner drops its parts immediately.
    parts: Vec<(i32, Weak<dyn EntityBase>)>,
    cell_shards: [RwLock<FxHashMap<Cell, SlotBucket>>; SPATIAL_SHARDS],
    cell_count: AtomicUsize,
    oversized: RwLock<Vec<usize>>,
    oversized_len: AtomicUsize,
    column_shards: [RwLock<FxHashMap<Column, SlotBucket>>; SPATIAL_SHARDS],
    column_count: AtomicUsize,
    column_oversized: RwLock<Vec<usize>>,
    column_oversized_len: AtomicUsize,
    slot_locks: Box<[Mutex<()>; SLOT_LOCKS]>,
    // Published on cross-cell/column moves before removing from old shards so concurrent readers
    // never miss a moving entity.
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
        self.bounds.push(AtomicBBox::new(bounds));
        let range = Self::entity_range(&bounds);
        self.ranges.push(AtomicCellRange::new(range));
        self.insert_cell_mut(slot, range);
        let col_range = Self::entity_column_range(&bounds);
        self.column_ranges.push(AtomicColumnRange::new(col_range));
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
                        entry.insert(SlotBucket::with_first(slot));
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
                    let members = entry.get_mut();
                    members.remove(slot);
                    if members.is_empty() {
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
                        entry.insert(SlotBucket::with_first(slot));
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
                    let members = entry.get_mut();
                    members.remove(slot);
                    if members.is_empty() {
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
                        entry.insert(SlotBucket::with_first(slot));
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
                    let members = entry.get_mut();
                    members.remove(slot);
                    if members.is_empty() {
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
                        entry.insert(SlotBucket::with_first(slot));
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
                    let members = entry.get_mut();
                    members.remove(slot);
                    if members.is_empty() {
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

    fn update_bounds(
        &self,
        entity_id: i32,
        store_entity_bounds: impl FnOnce(BoundingBox),
        area: BoundingBox,
    ) -> BoundsUpdate {
        let Some(&slot) = self.slots.get(&entity_id) else {
            store_entity_bounds(area);
            return BoundsUpdate::Changed(None);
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
        let prev_bounds = self.bounds[slot].load();
        if previous == next && prev_col == next_col {
            if bbox_eq(&prev_bounds, &area) {
                store_entity_bounds(area);
                return BoundsUpdate::Unchanged;
            }
            self.bounds[slot].store(area);
            store_entity_bounds(area);
            return BoundsUpdate::Changed(Some(prev_bounds));
        }

        let cell_changed = previous != next;
        if cell_changed {
            self.insert_cell_concurrent(slot, next, previous);
            self.ranges[slot].store(next);
        }
        if prev_col != next_col {
            self.insert_column_concurrent(slot, next_col, prev_col);
            self.column_ranges[slot].store(next_col);
        }

        self.bounds[slot].store(area);
        store_entity_bounds(area);

        // Publish the move before removing from old shards so concurrent readers observe either
        // the new shards or `slot` in `move_log`.
        let seq = self.move_seq.fetch_add(1, Ordering::AcqRel);
        let packed = u32::try_from(slot).map_or(0, |s| (move_log_tag(seq) << 32) | u64::from(s));
        self.move_log[(seq as usize) & MOVE_LOG_MASK].store(packed, Ordering::Release);

        if cell_changed {
            self.remove_cell_concurrent(slot, previous, next);
        }
        if prev_col != next_col {
            self.remove_column_concurrent(slot, prev_col, next_col);
        }
        BoundsUpdate::Changed(Some(prev_bounds))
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
        self.candidates_with_limit(area, matches, SMALL_QUERY_CELL_LIMIT)
    }

    fn candidates_with_limit(
        &self,
        area: &BoundingBox,
        matches: impl Fn(&'static EntityType) -> bool,
        cell_limit: u64,
    ) -> Vec<usize> {
        let matches = |slot: &usize| self.entities[*slot].is_some() && matches(self.types[*slot]);
        let Some(range) = CellRange::of(area) else {
            return (0..self.entities.len()).filter(matches).collect();
        };
        let seq_before = self.move_seq.load(Ordering::Acquire);
        let mut slots = if range.count() <= cell_limit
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

    /// Unordered candidate slots for collision queries, writing into a reusable buffer and
    /// avoiding O(N log N) sorting in both single-cell and multi-cell cases.
    /// Returns `true` when `tombstones == 0` and every live slot `0..self.entities.len()` is a
    /// candidate, letting callers scan the live snapshot directly without copying slot indices.
    #[expect(
        clippy::too_many_lines,
        reason = "handles single-cell, multi-cell, column-grid, and move-log paths with shared fast-exit checks"
    )]
    fn collect_unordered_candidates(&self, area: &BoundingBox, out: &mut Vec<usize>) -> bool {
        let no_tombstones = self.tombstones == 0;
        let entity_len = self.entities.len();
        let extend_members = |out: &mut Vec<usize>, members: &[usize]| {
            if no_tombstones {
                out.extend_from_slice(members);
            } else {
                out.extend(
                    members
                        .iter()
                        .copied()
                        .filter(|&slot| self.entities[slot].is_some()),
                );
            }
        };

        let Some(range) = CellRange::of(area) else {
            if no_tombstones {
                return true;
            }
            out.extend((0..entity_len).filter(|&slot| self.entities[slot].is_some()));
            return false;
        };
        let seq_before = self.move_seq.load(Ordering::Acquire);
        let range_count = range.count();
        let single_cell = range_count == 1 && self.oversized_len.load(Ordering::Acquire) == 0;
        if single_cell {
            let cell = range.min;
            let shard = self.cell_shards[cell_shard(cell)]
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(members) = shard.get(&cell) {
                if no_tombstones && members.slots.len() == entity_len {
                    return true;
                }
                extend_members(out, &members.slots);
            }
            drop(shard);
            let seq_after = self.move_seq.load(Ordering::Acquire);
            if seq_after == seq_before {
                return false;
            }
            if !self.collect_moved_slots(seq_before, seq_after, out, |&slot| {
                self.entities[slot].is_some()
            }) {
                if no_tombstones {
                    out.clear();
                    return true;
                }
                out.clear();
                out.extend((0..entity_len).filter(|&slot| self.entities[slot].is_some()));
                return false;
            }
            dedup_slots_bitset(out, entity_len);
            return false;
        }
        if range_count <= SMALL_QUERY_CELL_LIMIT
            && range_count <= self.cell_count.load(Ordering::Relaxed) as u64
        {
            for cell in range.cells() {
                let shard = self.cell_shards[cell_shard(cell)]
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(members) = shard.get(&cell) {
                    if no_tombstones && members.slots.len() == entity_len {
                        out.clear();
                        return true;
                    }
                    extend_members(out, &members.slots);
                }
            }
            if self.oversized_len.load(Ordering::Acquire) > 0 {
                let oversized = self
                    .oversized
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                extend_members(out, &oversized);
            }
        } else if let Some(col_range) = ColumnRange::of(area, COLUMN_SIZE) {
            if col_range.count() <= self.column_count.load(Ordering::Relaxed) as u64 {
                for col in col_range.columns() {
                    let shard = self.column_shards[column_shard(col)]
                        .read()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if let Some(members) = shard.get(&col) {
                        if no_tombstones && members.slots.len() == entity_len {
                            out.clear();
                            return true;
                        }
                        extend_members(out, &members.slots);
                    }
                }
            } else {
                for shard_lock in &self.column_shards {
                    let shard = shard_lock
                        .read()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    for (&col, members) in shard.iter() {
                        if col_range.contains(col) {
                            if no_tombstones && members.slots.len() == entity_len {
                                out.clear();
                                return true;
                            }
                            extend_members(out, &members.slots);
                        }
                    }
                }
            }
            if self.column_oversized_len.load(Ordering::Acquire) > 0 {
                let oversized = self
                    .column_oversized
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                extend_members(out, &oversized);
            }
        } else {
            if no_tombstones {
                return true;
            }
            out.extend((0..entity_len).filter(|&slot| self.entities[slot].is_some()));
            return false;
        }
        let seq_after = self.move_seq.load(Ordering::Acquire);
        if !self.collect_moved_slots(seq_before, seq_after, out, |&slot| {
            self.entities[slot].is_some()
        }) {
            if no_tombstones {
                out.clear();
                return true;
            }
            out.clear();
            out.extend((0..entity_len).filter(|&slot| self.entities[slot].is_some()));
            return false;
        }
        dedup_slots_bitset(out, entity_len);
        false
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

#[derive(Default)]
struct PlayerIndex {
    positions: Option<PlayerPositions>,
    registry: Weak<PlayerRegistry>,
    slots: FxHashMap<i32, usize>,
    uuids: FxHashMap<Uuid, usize>,
    fine_ranges: Vec<Option<ColumnRange>>,
    coarse_ranges: Vec<Option<ColumnRange>>,
    bounds: Vec<AtomicBBox>,
    fine_cells: FxHashMap<Column, Vec<usize>>,
    fine_oversized: Vec<usize>,
    coarse_cells: FxHashMap<Column, Vec<usize>>,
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
            self.bounds.push(AtomicBBox::new(bounds));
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
        cells: &mut FxHashMap<Column, Vec<usize>>,
        oversized: &mut Vec<usize>,
        slot: usize,
        range: Option<ColumnRange>,
    ) {
        if let Some(range) = range {
            for cell in range.columns() {
                cells.entry(cell).or_default().push(slot);
            }
        } else {
            oversized.push(slot);
        }
    }

    fn remove_from(
        cells: &mut FxHashMap<Column, Vec<usize>>,
        oversized: &mut Vec<usize>,
        slot: usize,
        previous: Option<ColumnRange>,
    ) {
        if let Some(previous) = previous {
            for cell in previous.columns() {
                if let std::collections::hash_map::Entry::Occupied(mut entry) = cells.entry(cell) {
                    entry.get_mut().retain(|member| *member != slot);
                    if entry.get().is_empty() {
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
        self.bounds[slot].store(*area);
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

    fn intersects(&self, slot: usize, area: &BoundingBox) -> bool {
        area.intersects(&self.bounds[slot].load())
    }

    fn collect_from_grid(
        cells: &FxHashMap<Column, Vec<usize>>,
        oversized: &[usize],
        range: ColumnRange,
    ) -> Vec<usize> {
        if oversized.is_empty() && range.count() == 1 {
            let mut slots = cells.get(&range.min).cloned().unwrap_or_default();
            if slots.len() > 1 {
                slots.sort_unstable();
            }
            return slots;
        }
        let mut slots: Vec<usize> = oversized.to_vec();
        if range.count() <= cells.len() as u64 {
            for cell in range.columns() {
                if let Some(members) = cells.get(&cell) {
                    slots.extend(members.iter().copied());
                }
            }
        } else {
            for (&cell, members) in cells {
                if range.contains(cell) {
                    slots.extend(members.iter().copied());
                }
            }
        }
        slots.sort_unstable();
        slots.dedup();
        slots
    }

    fn candidates_xz(&self, min_x: f64, max_x: f64, min_z: f64, max_z: f64) -> Vec<usize> {
        if let Some(fine_range) =
            ColumnRange::of_xz(min_x, max_x, min_z, max_z, PLAYER_FINE_CELL_SIZE)
            && fine_range.count() <= SMALL_QUERY_CELL_LIMIT
        {
            return Self::collect_from_grid(&self.fine_cells, &self.fine_oversized, fine_range);
        }
        let Some(range) = ColumnRange::of_xz(min_x, max_x, min_z, max_z, PLAYER_COARSE_CELL_SIZE)
        else {
            return (0..self.bounds.len()).collect();
        };
        Self::collect_from_grid(&self.coarse_cells, &self.coarse_oversized, range)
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

/// Padded superset snapshot of non-player entities in a region around recent explosions.
///
/// Newly spawned entities overlapping `cached_area` are appended incrementally to `added`
/// in registry order instead of invalidating the snapshot, and entities moving within
/// `cached_area` keep the snapshot valid. Players are queried separately so newly pushed
/// non-player entities always stay ordered before players.
#[expect(
    clippy::rc_buffer,
    reason = "uses Arc::make_mut to append newly spawned entities without reallocating"
)]
struct ExplosionQueryCache {
    expected_structural_gen: u64,
    entry_move_gen: u64,
    cached_area: BoundingBox,
    entities: Arc<Vec<Arc<dyn EntityBase>>>,
    added: Vec<Arc<dyn EntityBase>>,
}

/// Spatial index for the world's players and other entities.
pub struct EntityIndex {
    regions: Arc<RegionDirectory>,
    inner: RwLock<Index>,
    players: RwLock<PlayerIndex>,
    pending_uuids: Mutex<FxHashSet<Uuid>>,
    has_explosion_cache: AtomicBool,
    cache_area: AtomicBBox,
    entry_move_gen: AtomicU64,
    /// Monotonically bumped on every `set_bounds_atomic` change so installing `ExplosionQueryCache`
    /// never commits a snapshot that raced with a concurrent entity move.
    bounds_change_gen: AtomicU64,
    explosion_query_cache: Mutex<Option<ExplosionQueryCache>>,
}

impl EntityIndex {
    pub fn new(regions: Arc<RegionDirectory>) -> Self {
        Self {
            regions,
            inner: RwLock::default(),
            players: RwLock::default(),
            pending_uuids: Mutex::default(),
            has_explosion_cache: AtomicBool::new(false),
            cache_area: AtomicBBox::new(BoundingBox::new(Vector3::default(), Vector3::default())),
            entry_move_gen: AtomicU64::new(0),
            bounds_change_gen: AtomicU64::new(0),
            explosion_query_cache: Mutex::default(),
        }
    }

    pub(crate) fn clear_explosion_query_cache(&self) {
        if self.has_explosion_cache.load(Ordering::Acquire) {
            let mut cache = self
                .explosion_query_cache
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *cache = None;
            self.has_explosion_cache.store(false, Ordering::Release);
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

    pub(super) fn extract_push_meta(entity: &dyn EntityBase) -> (bool, Vec<Weak<dyn EntityBase>>) {
        Index::extract_entity_meta(entity)
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "forwards registry generation pairs and pre-extracted entity metadata without relocking"
    )]
    pub(super) fn on_registry_push(
        &self,
        expected_gen: u64,
        next_gen: u64,
        expected_structural_gen: u64,
        next_structural_gen: u64,
        entity: &Arc<dyn EntityBase>,
        is_listener: bool,
        sub_parts: Vec<Weak<dyn EntityBase>>,
    ) {
        let mut index = self
            .inner
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let has_parts = !sub_parts.is_empty();
        if index.synced_gen == expected_gen {
            index.push_entity_with_meta(entity, is_listener, sub_parts);
            index.synced_gen = next_gen;
        }
        drop(index);
        if self.has_explosion_cache.load(Ordering::Acquire) {
            let mut cache = self
                .explosion_query_cache
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(entry) = cache.as_mut() {
                if has_parts || entry.expected_structural_gen != expected_structural_gen {
                    *cache = None;
                    self.has_explosion_cache.store(false, Ordering::Release);
                } else {
                    entry.expected_structural_gen = next_structural_gen;
                    let b = entity.get_entity().bounding_box.load();
                    if entry.cached_area.intersects(&b) {
                        entry.added.push(entity.clone());
                    }
                }
            }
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
        let slots = if registry.is_empty() {
            Vec::new()
        } else {
            self.with_players(registry, |index| {
                let mut slots = index.candidates(&area);
                slots.retain(|&slot| index.intersects(slot, &area));
                slots
            })
        };
        slots.into_iter().map(move |slot| registry[slot].clone())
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

    /// Collects collidable entity bounding boxes overlapping `area` without changing
    /// `EntityBase::is_collidable` semantics or allocating temporary `Vec<Arc<_>>` buffers
    /// on the hot path.
    #[expect(
        clippy::too_many_lines,
        reason = "handles explosion-cache reuse, live-snapshot zero-upgrade path, and weak-upgrade fallback"
    )]
    pub(crate) fn collect_collidable_boxes(
        &self,
        registry: &EntityRegistry,
        players: &Arc<PlayerRegistry>,
        area: &BoundingBox,
        caller: &dyn EntityBase,
        out: &mut Vec<BoundingBox>,
    ) {
        #[inline]
        fn check_entity_collider(
            entity: &Arc<dyn EntityBase>,
            area: &BoundingBox,
            self_id: i32,
            caller: &dyn EntityBase,
            caller_entity: &crate::entity::Entity,
            check_removed: bool,
        ) -> Option<BoundingBox> {
            #[cfg(debug_assertions)]
            {
                let other = entity.get_entity();
                if (!check_removed || !other.is_removed())
                    && area.intersects(&other.bounding_box.load())
                {
                    crate::world::entities::entity_islands::check_reached(other.entity_id);
                }
            }
            if std::ptr::addr_eq(Arc::as_ptr(entity), caller) {
                return None;
            }
            if !entity.is_collidable(Some(caller)) {
                return None;
            }
            let other = entity.get_entity();
            if (check_removed && other.is_removed())
                || other.entity_id == self_id
                || entity.is_spectator()
                || caller_entity.is_passenger_of_same_vehicle(other)
            {
                return None;
            }
            let bbox = other.bounding_box.load();
            area.intersects(&bbox).then_some(bbox)
        }

        let caller_entity = caller.get_entity();
        let self_id = caller_entity.entity_id;

        let mut handled_entities = false;
        if self.has_explosion_cache.load(Ordering::Acquire) {
            let structural_gen = registry.structural_gen();
            let entry_move_gen = self.entry_move_gen.load(Ordering::Acquire);
            let cached_entities = {
                let mut cache = self
                    .explosion_query_cache
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(entry) = cache.as_mut()
                    && entry.expected_structural_gen == structural_gen
                    && entry.entry_move_gen == entry_move_gen
                    && area.min.x >= entry.cached_area.min.x
                    && area.min.y >= entry.cached_area.min.y
                    && area.min.z >= entry.cached_area.min.z
                    && area.max.x <= entry.cached_area.max.x
                    && area.max.y <= entry.cached_area.max.y
                    && area.max.z <= entry.cached_area.max.z
                    && entry.entities.len() + entry.added.len() <= 4096
                {
                    if !entry.added.is_empty() {
                        let vec = Arc::make_mut(&mut entry.entities);
                        vec.append(&mut entry.added);
                    }
                    Some(entry.entities.clone())
                } else {
                    None
                }
            };
            if let Some(entities) = cached_entities {
                for entity in entities.iter() {
                    if let Some(bbox) =
                        check_entity_collider(entity, area, self_id, caller, caller_entity, true)
                    {
                        out.push(bbox);
                    }
                }
                handled_entities = true;
            }
        }

        if !handled_entities {
            enum ScanMode {
                AllSnapshot,
                IndexedSnapshot,
                Fallback,
            }

            let snapshot = registry.load_guard_if_no_tombstones();
            let mut scratch = COLLISION_SLOTS_SCRATCH.take();
            scratch.clear();
            let mut fallback: Vec<(usize, Arc<dyn EntityBase>)> = Vec::new();
            let mut parts: Vec<Arc<dyn EntityBase>> = Vec::new();
            let mode = self.with_index(registry, |index| {
                let all_slots = index.collect_unordered_candidates(area, &mut scratch);
                if !index.parts.is_empty() {
                    parts.extend(
                        index
                            .parts
                            .iter()
                            .filter_map(|(_, weak)| weak.upgrade())
                            .filter(|part| part.get_entity().bounding_box.load().intersects(area)),
                    );
                }
                if let Some((snap_gen, ref snap)) = snapshot
                    && index.tombstones == 0
                    && index.synced_gen == snap_gen
                    && registry.live_gen() == snap_gen
                    && index.entities.len() == snap.len()
                {
                    if all_slots {
                        ScanMode::AllSnapshot
                    } else {
                        ScanMode::IndexedSnapshot
                    }
                } else {
                    if all_slots {
                        fallback.extend(
                            (0..index.entities.len())
                                .filter(|&slot| index.intersects(slot, area))
                                .filter_map(|slot| {
                                    index.entities[slot]
                                        .as_ref()
                                        .and_then(Weak::upgrade)
                                        .map(|e| (slot, e))
                                }),
                        );
                    } else {
                        fallback.extend(
                            scratch
                                .iter()
                                .copied()
                                .filter(|&slot| index.intersects(slot, area))
                                .filter_map(|slot| {
                                    index.entities[slot]
                                        .as_ref()
                                        .and_then(Weak::upgrade)
                                        .map(|e| (slot, e))
                                }),
                        );
                    }
                    ScanMode::Fallback
                }
            });
            match mode {
                ScanMode::AllSnapshot => {
                    if let Some((_, ref snap)) = snapshot {
                        for entity in snap.iter() {
                            if let Some(bbox) = check_entity_collider(
                                entity,
                                area,
                                self_id,
                                caller,
                                caller_entity,
                                false,
                            ) {
                                out.push(bbox);
                            }
                        }
                    }
                }
                ScanMode::IndexedSnapshot => {
                    if let Some((_, ref snap)) = snapshot {
                        let mut hits: Vec<(usize, BoundingBox)> = Vec::new();
                        for &slot in &scratch {
                            if let Some(bbox) = check_entity_collider(
                                &snap[slot],
                                area,
                                self_id,
                                caller,
                                caller_entity,
                                false,
                            ) {
                                hits.push((slot, bbox));
                            }
                        }
                        if hits.len() > 1 {
                            hits.sort_unstable_by_key(|&(slot, _)| slot);
                        }
                        out.extend(hits.into_iter().map(|(_, bbox)| bbox));
                    }
                }
                ScanMode::Fallback => {
                    let mut hits: Vec<(usize, BoundingBox)> = Vec::new();
                    for &(slot, ref entity) in &fallback {
                        if let Some(bbox) = check_entity_collider(
                            entity,
                            area,
                            self_id,
                            caller,
                            caller_entity,
                            false,
                        ) {
                            hits.push((slot, bbox));
                        }
                    }
                    if hits.len() > 1 {
                        hits.sort_unstable_by_key(|&(slot, _)| slot);
                    }
                    out.extend(hits.into_iter().map(|(_, bbox)| bbox));
                }
            }
            if scratch.capacity() <= COLLISION_SCRATCH_MAX_CAP {
                COLLISION_SLOTS_SCRATCH.set(scratch);
            }
            for part in &parts {
                if let Some(bbox) =
                    check_entity_collider(part, area, self_id, caller, caller_entity, false)
                {
                    out.push(bbox);
                }
            }
        }

        if !players.is_empty() {
            for player in self.query_players(players, *area) {
                let entity: Arc<dyn EntityBase> = player;
                if let Some(bbox) =
                    check_entity_collider(&entity, area, self_id, caller, caller_entity, false)
                {
                    out.push(bbox);
                }
            }
        }
    }

    pub(crate) fn query_explosion_box(
        &self,
        registry: &EntityRegistry,
        players: &Arc<PlayerRegistry>,
        area: BoundingBox,
    ) -> ExplosionQueryResult {
        let matched_players: Vec<Arc<Player>> = if players.is_empty() {
            Vec::new()
        } else {
            self.query_players(players, area).collect()
        };
        let structural_gen = registry.structural_gen();
        let entry_move_gen = self.entry_move_gen.load(Ordering::Acquire);
        let bounds_before = self.bounds_change_gen.load(Ordering::Acquire);

        if self.has_explosion_cache.load(Ordering::Acquire) {
            let mut cache = self
                .explosion_query_cache
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(entry) = cache.as_mut()
                && entry.expected_structural_gen == structural_gen
                && entry.entry_move_gen == entry_move_gen
                && area.min.x >= entry.cached_area.min.x
                && area.min.y >= entry.cached_area.min.y
                && area.min.z >= entry.cached_area.min.z
                && area.max.x <= entry.cached_area.max.x
                && area.max.y <= entry.cached_area.max.y
                && area.max.z <= entry.cached_area.max.z
            {
                if !entry.added.is_empty() {
                    let vec = Arc::make_mut(&mut entry.entities);
                    vec.append(&mut entry.added);
                    // Compact dead entries when most of the leading entries have been removed.
                    if vec.len() >= 512 {
                        let dead = vec
                            .iter()
                            .take(64)
                            .filter(|e| e.get_entity().is_removed())
                            .count();
                        if dead >= 48 {
                            vec.retain(|e| !e.get_entity().is_removed());
                        }
                    }
                }
                return (entry.entities.clone(), matched_players);
            }
        }

        // Pad the cached box slightly for typical blasts so nearby explosions in a chain
        // reuse one superset snapshot without over-scanning distant entities.
        let span_x = area.max.x - area.min.x;
        let pad = if span_x <= 32.0 { 2.0 } else { 0.0 };
        let cached_area = if pad > 0.0 {
            area.expand_all(pad)
        } else {
            area
        };
        let (entities, has_parts) = self.with_index(registry, |index| {
            let slots = index.candidates_with_limit(&cached_area, |_| true, 256);
            let entities: Vec<Arc<dyn EntityBase>> = slots
                .into_iter()
                .filter(|&slot| index.intersects(slot, &cached_area))
                .filter_map(|slot| index.entities[slot].as_ref().and_then(Weak::upgrade))
                .collect();
            let parts: Vec<_> = index
                .parts
                .iter()
                .filter_map(|(_, weak)| weak.upgrade())
                .filter(|part| {
                    part.get_entity()
                        .bounding_box
                        .load()
                        .intersects(&cached_area)
                })
                .collect();
            let has_parts = !index.parts.is_empty();
            let mut out = entities;
            out.extend(parts);
            (out, has_parts)
        });

        let result = Arc::new(entities);
        let structural_after = registry.structural_gen();
        let entry_move_after = self.entry_move_gen.load(Ordering::Acquire);
        let bounds_after = self.bounds_change_gen.load(Ordering::Acquire);
        if pad > 0.0
            && !has_parts
            && structural_after == structural_gen
            && entry_move_after == entry_move_gen
            && bounds_after == bounds_before
        {
            // Install `cache_area` and verify `bounds_change_gen` while holding the cache lock so
            // no reader can observe a snapshot that raced with a concurrent `set_bounds_atomic` move.
            let mut cache = self
                .explosion_query_cache
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            self.cache_area.store(cached_area);
            *cache = Some(ExplosionQueryCache {
                expected_structural_gen: structural_gen,
                entry_move_gen,
                cached_area,
                entities: result.clone(),
                added: Vec::new(),
            });
            self.has_explosion_cache.store(true, Ordering::SeqCst);
            if self.bounds_change_gen.load(Ordering::SeqCst) != bounds_before {
                *cache = None;
                self.has_explosion_cache.store(false, Ordering::Release);
            }
            drop(cache);
        }
        (result, matched_players)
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

    pub(crate) fn set_bounds_atomic(&self, entity_id: i32, bounds: &AtomicBBox, area: BoundingBox) {
        self.regions
            .update_member_bounds(RegionMember::Entity(entity_id), &area);
        let index = self
            .inner
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let BoundsUpdate::Changed(prev_opt) =
            index.update_bounds(entity_id, |b| bounds.store(b), area)
        {
            self.bounds_change_gen.fetch_add(1, Ordering::SeqCst);
            if self.has_explosion_cache.load(Ordering::SeqCst) {
                let cached = self.cache_area.load();
                if area.intersects(&cached) && prev_opt.is_none_or(|prev| !prev.intersects(&cached))
                {
                    self.entry_move_gen.fetch_add(1, Ordering::Release);
                }
            }
        }
    }

    pub(crate) fn set_player_bounds_atomic(
        &self,
        entity_id: i32,
        bounds: &AtomicBBox,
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

    fn ids(world: &crate::world::World, area: &BoundingBox) -> Vec<i32> {
        world
            .get_entities_at_box(area)
            .iter()
            .map(|entity| entity.get_entity().entity_id)
            .collect()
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
