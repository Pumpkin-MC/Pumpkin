use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering, fence};
use std::sync::{Mutex, RwLock};

use crossbeam::atomic::AtomicCell;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector2::Vector2;
use pumpkin_util::math::vector3::Vector3;
use rustc_hash::FxHashMap;

/// Maximum chunk box size indexed per navigating mob before falling back to `oversized`.
/// 36 chunks covers a 6x6 chunk area (~96x96 blocks), comfortably above vanilla follow ranges.
const MAX_INDEXED_CHUNKS: usize = 36;

/// Horizontal slack (in blocks) for `middle = (end + entity_pos) * 0.5` while the mob stays
/// inside its anchored chunk (`|dx| < 16.0` => `|d_middle_x| < 8.0`, plus 0.5 block-center margin).
const ANCHOR_CENTER_SLACK: f64 = 8.5;

/// Bounded history of recent collision-shape block updates used to check whether a newly
/// installed path was invalidated between `prepare_evaluator` and index registration.
const RECENT_CHANGE_CAPACITY: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChunkCoverage {
    Box {
        min_cx: i32,
        max_cx: i32,
        min_cz: i32,
        max_cz: i32,
    },
    Oversized,
}

impl ChunkCoverage {
    fn union(self, other: Self) -> Self {
        match (self, other) {
            (
                Self::Box {
                    min_cx: a_min_x,
                    max_cx: a_max_x,
                    min_cz: a_min_z,
                    max_cz: a_max_z,
                },
                Self::Box {
                    min_cx: b_min_x,
                    max_cx: b_max_x,
                    min_cz: b_min_z,
                    max_cz: b_max_z,
                },
            ) => {
                let min_cx = a_min_x.min(b_min_x);
                let max_cx = a_max_x.max(b_max_x);
                let min_cz = a_min_z.min(b_min_z);
                let max_cz = a_max_z.max(b_max_z);
                let width = i64::from(max_cx) - i64::from(min_cx) + 1;
                let depth = i64::from(max_cz) - i64::from(min_cz) + 1;
                if width > 0
                    && depth > 0
                    && usize::try_from(width.saturating_mul(depth))
                        .is_ok_and(|count| count <= MAX_INDEXED_CHUNKS)
                {
                    Self::Box {
                        min_cx,
                        max_cx,
                        min_cz,
                        max_cz,
                    }
                } else {
                    Self::Oversized
                }
            }
            _ => Self::Oversized,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct NavEntry {
    end_pos: BlockPos,
    radius: f64,
    anchor_pos: Vector3<f64>,
    pending_pos: Option<Vector3<f64>>,
    coverage: ChunkCoverage,
}

impl NavEntry {
    fn compute_coverage(end_pos: BlockPos, anchor_pos: Vector3<f64>, radius: f64) -> ChunkCoverage {
        let mid_x = f64::midpoint(f64::from(end_pos.0.x), anchor_pos.x);
        let mid_z = f64::midpoint(f64::from(end_pos.0.z), anchor_pos.z);
        let reach = radius + ANCHOR_CENTER_SLACK;
        if !mid_x.is_finite() || !mid_z.is_finite() || !reach.is_finite() || reach < 0.0 {
            return ChunkCoverage::Oversized;
        }
        // `dist_to_center_sqr` evaluates `(bx + 0.5 - mid_x)^2`, so valid integer coordinates
        // satisfy `mid_x - reach - 0.5 < bx < mid_x + reach - 0.5`.
        let min_bx = (mid_x - reach - 0.5).floor() as i32;
        let max_bx = (mid_x + reach - 0.5).ceil() as i32;
        let min_bz = (mid_z - reach - 0.5).floor() as i32;
        let max_bz = (mid_z + reach - 0.5).ceil() as i32;
        let min_cx = min_bx.div_euclid(16);
        let max_cx = max_bx.div_euclid(16);
        let min_cz = min_bz.div_euclid(16);
        let max_cz = max_bz.div_euclid(16);

        let width = i64::from(max_cx) - i64::from(min_cx) + 1;
        let depth = i64::from(max_cz) - i64::from(min_cz) + 1;
        if width > 0
            && depth > 0
            && usize::try_from(width.saturating_mul(depth))
                .is_ok_and(|count| count <= MAX_INDEXED_CHUNKS)
        {
            ChunkCoverage::Box {
                min_cx,
                max_cx,
                min_cz,
                max_cz,
            }
        } else {
            ChunkCoverage::Oversized
        }
    }

    #[inline]
    fn may_affect_at(&self, anchor: Vector3<f64>, position: BlockPos) -> bool {
        let mid_x = f64::midpoint(f64::from(self.end_pos.0.x), anchor.x);
        let mid_z = f64::midpoint(f64::from(self.end_pos.0.z), anchor.z);
        let reach = self.radius + ANCHOR_CENTER_SLACK;
        if !mid_x.is_finite() || !mid_z.is_finite() || !reach.is_finite() {
            return true;
        }
        ((f64::from(position.0.x) + 0.5) - mid_x).abs() < reach
            && ((f64::from(position.0.z) + 0.5) - mid_z).abs() < reach
    }

    #[inline]
    fn may_affect(&self, position: BlockPos) -> bool {
        self.may_affect_at(self.anchor_pos, position)
            || self
                .pending_pos
                .is_some_and(|pending| self.may_affect_at(pending, position))
    }
}

#[derive(Default)]
struct NavIndexState {
    entries: FxHashMap<i32, NavEntry>,
    by_chunk: FxHashMap<Vector2<i32>, Vec<i32>>,
    oversized: Vec<i32>,
}

impl NavIndexState {
    fn insert_coverage(&mut self, entity_id: i32, coverage: ChunkCoverage) {
        match coverage {
            ChunkCoverage::Box {
                min_cx,
                max_cx,
                min_cz,
                max_cz,
            } => {
                for cx in min_cx..=max_cx {
                    for cz in min_cz..=max_cz {
                        self.by_chunk
                            .entry(Vector2::new(cx, cz))
                            .or_default()
                            .push(entity_id);
                    }
                }
            }
            ChunkCoverage::Oversized => self.oversized.push(entity_id),
        }
    }

    fn remove_coverage(&mut self, entity_id: i32, coverage: ChunkCoverage) {
        match coverage {
            ChunkCoverage::Box {
                min_cx,
                max_cx,
                min_cz,
                max_cz,
            } => {
                for cx in min_cx..=max_cx {
                    for cz in min_cz..=max_cz {
                        let chunk = Vector2::new(cx, cz);
                        if let Some(bucket) = self.by_chunk.get_mut(&chunk) {
                            if let Some(idx) = bucket.iter().position(|&id| id == entity_id) {
                                bucket.swap_remove(idx);
                            }
                            if bucket.is_empty() {
                                self.by_chunk.remove(&chunk);
                            }
                        }
                    }
                }
            }
            ChunkCoverage::Oversized => {
                if let Some(idx) = self.oversized.iter().position(|&id| id == entity_id) {
                    self.oversized.swap_remove(idx);
                }
            }
        }
    }
}

#[derive(Default)]
struct RecentBlockChanges {
    entries: VecDeque<(u64, BlockPos)>,
    contiguous_from: u64,
    last_recorded: u64,
}

impl RecentBlockChanges {
    fn push(&mut self, sequence: u64, position: BlockPos) {
        if self.entries.is_empty() || sequence != self.last_recorded.saturating_add(1) {
            self.entries.clear();
            self.contiguous_from = sequence;
        } else if self.entries.len() == RECENT_CHANGE_CAPACITY {
            self.entries.pop_front();
            if let Some(&(front_seq, _)) = self.entries.front() {
                self.contiguous_from = front_seq;
            }
        }
        self.entries.push_back((sequence, position));
        self.last_recorded = sequence;
    }

    fn changes_since(&self, seen: u64, current_seq: u64) -> RecentChanges {
        let first_needed = seen.saturating_add(1);
        if self.entries.is_empty()
            || self.contiguous_from > first_needed
            || self.last_recorded < current_seq
        {
            return RecentChanges::Overflow;
        }
        let positions = self
            .entries
            .iter()
            .filter_map(|&(seq, pos)| (seq > seen && seq <= current_seq).then_some((seq, pos)))
            .collect();
        RecentChanges::Exact(positions)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum RecentChanges {
    Exact(Vec<(u64, BlockPos)>),
    Overflow,
}

/// Stack-buffered candidate entity IDs returned by [`NavigationBlockIndex::collect_candidates`].
/// Avoids heap allocations in the common case where <= 8 navigating mobs overlap a changed block.
pub struct NavCandidates {
    inline: [i32; 8],
    inline_len: usize,
    overflow: Option<Vec<i32>>,
}

impl NavCandidates {
    const fn new() -> Self {
        Self {
            inline: [0; 8],
            inline_len: 0,
            overflow: None,
        }
    }

    #[inline]
    fn push(&mut self, entity_id: i32) {
        if let Some(vec) = &mut self.overflow {
            vec.push(entity_id);
        } else if self.inline_len < self.inline.len() {
            self.inline[self.inline_len] = entity_id;
            self.inline_len += 1;
        } else {
            let mut vec = Vec::with_capacity(self.inline.len() * 2);
            vec.extend_from_slice(&self.inline);
            vec.push(entity_id);
            self.overflow = Some(vec);
        }
    }

    #[inline]
    pub fn as_slice(&self) -> &[i32] {
        self.overflow
            .as_deref()
            .unwrap_or(&self.inline[..self.inline_len])
    }
}

/// Spatial index of mobs that currently hold an active, recomputable navigation path.
///
/// Lets `World::send_block_updated` notify only the mobs whose `should_recompute_path`
/// bounding sphere can intersect the changed block instead of scanning every entity in
/// the world on every collision-shape change.
#[derive(Default)]
pub struct NavigationBlockIndex {
    active_count: AtomicUsize,
    state: RwLock<NavIndexState>,
    recent_changes: Mutex<RecentBlockChanges>,
}

impl NavigationBlockIndex {
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.active_count.load(Ordering::SeqCst) == 0
    }

    pub fn record_recent_change(&self, sequence: u64, position: BlockPos) {
        self.recent_changes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(sequence, position);
    }

    pub fn recent_changes_since(&self, seen: u64, current_seq: u64) -> RecentChanges {
        self.recent_changes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .changes_since(seen, current_seq)
    }

    /// Registers or updates a navigating mob's spatial bounds.
    ///
    /// Returns `true` if `entity_id` was already continuously registered with bounds that
    /// already covered `(end_pos, radius)` (same endpoint and non-increasing radius).
    pub fn register(
        &self,
        entity_id: i32,
        end_pos: BlockPos,
        radius: f64,
        nav_watching: &AtomicBool,
        entity_pos: &AtomicCell<Vector3<f64>>,
    ) -> bool {
        let mut state = self
            .state
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Publish `nav_watching` before reading `entity_pos` (paired with `Entity::set_pos`'s
        // SeqCst fence) so concurrent chunk crossings cannot leave a stale anchor.
        nav_watching.store(true, Ordering::SeqCst);
        fence(Ordering::SeqCst);
        let anchor_pos = entity_pos.load();
        let pending_pos = state
            .entries
            .get(&entity_id)
            .and_then(|old| old.pending_pos);
        let base_coverage = NavEntry::compute_coverage(end_pos, anchor_pos, radius);
        let coverage = pending_pos.map_or(base_coverage, |pending| {
            base_coverage.union(NavEntry::compute_coverage(end_pos, pending, radius))
        });
        let new_entry = NavEntry {
            end_pos,
            radius,
            anchor_pos,
            pending_pos,
            coverage,
        };
        let was_continuously_covered = if let Some(old) = state.entries.insert(entity_id, new_entry)
        {
            if old.coverage != coverage {
                state.remove_coverage(entity_id, old.coverage);
                state.insert_coverage(entity_id, coverage);
            }
            old.end_pos == end_pos && old.radius >= radius
        } else {
            state.insert_coverage(entity_id, coverage);
            self.active_count.fetch_add(1, Ordering::SeqCst);
            false
        };
        drop(state);
        fence(Ordering::SeqCst);
        was_continuously_covered
    }

    /// Expands a navigating mob's coverage to include `new_pos` before publishing `new_pos`
    /// to `Entity::pos`, so concurrent block updates cannot miss either endpoint during a move.
    pub fn prepare_entity_move(&self, entity_id: i32, new_pos: Vector3<f64>) {
        let mut state = self
            .state
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(existing) = state.entries.get(&entity_id).copied() else {
            return;
        };
        let next_coverage = NavEntry::compute_coverage(existing.end_pos, new_pos, existing.radius);
        let combined = existing.coverage.union(next_coverage);
        let updated = NavEntry {
            pending_pos: Some(new_pos),
            coverage: combined,
            ..existing
        };
        state.entries.insert(entity_id, updated);
        if existing.coverage != combined {
            state.remove_coverage(entity_id, existing.coverage);
            state.insert_coverage(entity_id, combined);
        }
        drop(state);
        fence(Ordering::SeqCst);
    }

    /// Updates a navigating mob's anchored chunk bounds after it crosses a chunk boundary.
    /// Clears `nav_watching` under the write lock if the entity is no longer registered.
    pub fn on_entity_moved(
        &self,
        entity_id: i32,
        nav_watching: &AtomicBool,
        entity_pos: &AtomicCell<Vector3<f64>>,
    ) {
        let mut state = self
            .state
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(existing) = state.entries.get(&entity_id).copied() else {
            nav_watching.store(false, Ordering::Release);
            return;
        };
        let new_pos = entity_pos.load();
        let new_coverage = NavEntry::compute_coverage(existing.end_pos, new_pos, existing.radius);
        let updated = NavEntry {
            anchor_pos: new_pos,
            pending_pos: None,
            coverage: new_coverage,
            ..existing
        };
        state.entries.insert(entity_id, updated);
        if existing.coverage != new_coverage {
            state.remove_coverage(entity_id, existing.coverage);
            state.insert_coverage(entity_id, new_coverage);
        }
    }

    pub fn unregister(&self, entity_id: i32, nav_watching: Option<&AtomicBool>) {
        if self.is_empty() && nav_watching.is_none_or(|flag| !flag.load(Ordering::Acquire)) {
            return;
        }
        let mut state = self
            .state
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(old) = state.entries.remove(&entity_id) {
            state.remove_coverage(entity_id, old.coverage);
            self.active_count.fetch_sub(1, Ordering::SeqCst);
        }
        if let Some(flag) = nav_watching {
            flag.store(false, Ordering::Release);
        }
    }

    pub fn collect_candidates(&self, position: BlockPos) -> NavCandidates {
        let mut out = NavCandidates::new();
        if self.is_empty() {
            return out;
        }
        let chunk = position.chunk_position();
        let state = self
            .state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(bucket) = state.by_chunk.get(&chunk) {
            for &entity_id in bucket {
                if state
                    .entries
                    .get(&entity_id)
                    .is_some_and(|entry| entry.may_affect(position))
                {
                    out.push(entity_id);
                }
            }
        }
        for &entity_id in &state.oversized {
            if state
                .entries
                .get(&entity_id)
                .is_some_and(|entry| entry.may_affect(position))
            {
                out.push(entity_id);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn register_query_move_and_unregister_respects_sphere_bounds() {
        let index = NavigationBlockIndex::default();
        let watching = AtomicBool::new(false);
        let pos = AtomicCell::new(Vector3::new(0.5, 64.0, 0.5));
        assert!(index.is_empty());

        let end = BlockPos::new(10, 64, 10);
        assert!(!index.register(42, end, 12.0, &watching, &pos));
        assert!(!index.is_empty());
        assert!(watching.load(Ordering::Acquire));

        let near = index.collect_candidates(BlockPos::new(5, 64, 5));
        assert_eq!(near.as_slice(), &[42]);

        let far = index.collect_candidates(BlockPos::new(500, 64, 500));
        assert!(far.as_slice().is_empty());

        // Preparing a teleport widens coverage to both old and new midpoints until finalized,
        // even if a concurrent re-registration replaces the route mid-move.
        let dest = Vector3::new(990.5, 64.0, 990.5);
        index.prepare_entity_move(42, dest);
        assert!(index.register(42, end, 12.0, &watching, &pos));
        assert_eq!(
            index.collect_candidates(BlockPos::new(5, 64, 5)).as_slice(),
            &[42]
        );
        assert_eq!(
            index
                .collect_candidates(BlockPos::new(500, 64, 500))
                .as_slice(),
            &[42]
        );

        // Finalizing the teleport shifts anchored coverage to the new midpoint.
        pos.store(dest);
        index.on_entity_moved(42, &watching, &pos);
        assert!(watching.load(Ordering::Acquire));
        let new_mid = index.collect_candidates(BlockPos::new(500, 64, 500));
        assert_eq!(new_mid.as_slice(), &[42]);
        assert!(
            index
                .collect_candidates(BlockPos::new(5, 64, 5))
                .as_slice()
                .is_empty()
        );

        // Unregister without flag leaves stale `watching == true` until `on_entity_moved` heals it.
        index.unregister(42, None);
        assert!(index.is_empty());
        index.on_entity_moved(42, &watching, &pos);
        assert!(!watching.load(Ordering::Acquire));
    }

    #[test]
    fn oversized_paths_fall_back_cleanly_without_duplicates() {
        let index = NavigationBlockIndex::default();
        let watching = AtomicBool::new(false);
        let pos = AtomicCell::new(Vector3::new(0.5, 64.0, 0.5));
        index.register(7, BlockPos::new(0, 64, 0), 200.0, &watching, &pos);
        let hits = index.collect_candidates(BlockPos::new(150, 64, 150));
        assert_eq!(hits.as_slice(), &[7]);
        let misses = index.collect_candidates(BlockPos::new(500, 64, 500));
        assert!(misses.as_slice().is_empty());
        index.unregister(7, Some(&watching));
        assert!(index.is_empty());
        assert!(!watching.load(Ordering::Acquire));
    }

    #[test]
    fn candidates_spill_from_inline_buffer_past_eight_mobs() {
        let index = NavigationBlockIndex::default();
        let watching = AtomicBool::new(false);
        let pos = AtomicCell::new(Vector3::new(4.5, 64.0, 4.5));
        for id in 1..=12 {
            index.register(id, BlockPos::new(8, 64, 8), 10.0, &watching, &pos);
        }
        let mut hits = index
            .collect_candidates(BlockPos::new(6, 64, 6))
            .as_slice()
            .to_vec();
        hits.sort_unstable();
        assert_eq!(hits, (1..=12).collect::<Vec<_>>());
    }

    #[test]
    fn coverage_never_misses_any_block_inside_should_recompute_sphere_within_anchor_chunk() {
        let index = NavigationBlockIndex::default();
        let watching = AtomicBool::new(false);

        for (end, anchor, moved_pos) in [
            (
                BlockPos::new(19, 64, -7),
                Vector3::new(0.05, 64.0, 0.05),
                Vector3::new(15.99, 120.0, 15.99),
            ),
            (
                BlockPos::new(-20, 64, -20),
                Vector3::new(-0.01, 64.0, -0.01),
                Vector3::new(-15.99, 10.0, -15.99),
            ),
        ] {
            let pos = AtomicCell::new(anchor);
            let radius = 10.0;
            index.register(1, end, radius, &watching, &pos);
            let middle = (end.0.to_f64() + moved_pos) * 0.5;
            let min_x = (middle.x - radius - 2.0).floor() as i32;
            let max_x = (middle.x + radius + 2.0).ceil() as i32;
            let min_z = (middle.z - radius - 2.0).floor() as i32;
            let max_z = (middle.z + radius + 2.0).ceil() as i32;

            for bx in min_x..=max_x {
                for bz in min_z..=max_z {
                    let block = BlockPos::new(bx, middle.y.floor() as i32, bz);
                    if block.dist_to_center_sqr(middle.x, middle.y, middle.z) < radius * radius {
                        let candidates = index.collect_candidates(block);
                        assert_eq!(
                            candidates.as_slice(),
                            &[1],
                            "missed affected block {block:?} for moved_pos={moved_pos:?}"
                        );
                    }
                }
            }
            index.unregister(1, Some(&watching));
        }
    }

    #[test]
    fn recent_changes_detects_exact_range_gaps_eviction_and_out_of_order() {
        let index = NavigationBlockIndex::default();
        index.record_recent_change(5, BlockPos::new(1, 64, 1));
        index.record_recent_change(6, BlockPos::new(2, 64, 2));
        assert_eq!(
            index.recent_changes_since(4, 6),
            RecentChanges::Exact(vec![
                (5, BlockPos::new(1, 64, 1)),
                (6, BlockPos::new(2, 64, 2)),
            ])
        );

        // Gap in sequence numbers degrades conservatively to Overflow.
        index.record_recent_change(9, BlockPos::new(3, 64, 3));
        assert_eq!(index.recent_changes_since(6, 9), RecentChanges::Overflow);

        // Out-of-order push degrades conservatively to Overflow.
        index.record_recent_change(11, BlockPos::new(4, 64, 4));
        index.record_recent_change(10, BlockPos::new(5, 64, 5));
        assert_eq!(index.recent_changes_since(9, 11), RecentChanges::Overflow);

        // Ring eviction past RECENT_CHANGE_CAPACITY degrades old queries to Overflow
        // while keeping the newest window exact.
        let base = 100u64;
        for offset in 0..=(RECENT_CHANGE_CAPACITY as u64 + 5) {
            index.record_recent_change(base + offset, BlockPos::new(offset as i32, 64, 0));
        }
        let newest = base + RECENT_CHANGE_CAPACITY as u64 + 5;
        assert_eq!(
            index.recent_changes_since(base, newest),
            RecentChanges::Overflow
        );
        assert_eq!(
            index.recent_changes_since(newest - 2, newest),
            RecentChanges::Exact(vec![
                (newest - 1, BlockPos::new((newest - 1 - base) as i32, 64, 0)),
                (newest, BlockPos::new((newest - base) as i32, 64, 0)),
            ])
        );
    }
}
