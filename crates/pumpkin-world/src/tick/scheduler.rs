//! Stores scheduled updates for one kind of tick in a single chunk.
//!
//! Blocks and fluids can both have an update due at the same position, so
//! each chunk keeps a separate [`ChunkTickScheduler`] for each kind.
//!
//! An empty queue owns no heap storage. A few updates fit in a list sorted
//! by their remaining delay. Busy chunks use a timing wheel and a set of
//! pending updates to avoid searching the whole list for duplicates.
//!
//! Both representations use the same slot numbers. The current slot is due
//! on the next step, so delays of zero and one both use that slot. Only
//! advancing this chunk's queue changes how long its updates have left.

use std::{hash::Hash, sync::Mutex};

use pumpkin_util::math::position::BlockPos;
use rustc_hash::FxHashSet;

use crate::tick::{MAX_TICK_DELAY, OrderedTick, ScheduledTick};

// Leave room for a burst of updates after a wheel shrinks back to a list.
// Otherwise a chunk near the cutoff could rebuild the wheel every tick.
const MAX_SPARSE_TICKS: usize = 8;
const SHRINK_AT: usize = 2;

/// Stores pending updates for one chunk, keyed by position and value.
///
/// Use [`Self::schedule_tick`] to add an update. Scheduling the same value
/// at the same position again leaves the original delay and priority intact.
/// Once an update has been collected, its callback can schedule it again.
pub struct ChunkTickScheduler<T> {
    inner: Mutex<Option<Box<TickQueue<T>>>>,
}

struct TickQueue<T> {
    next: u8,
    storage: TickStorage<T>,
}

enum TickStorage<T> {
    Sparse(Vec<(u8, OrderedTick<T>)>),
    Wheel(Box<TimingWheel<T>>),
}

struct TimingWheel<T> {
    slots: [Vec<OrderedTick<T>>; MAX_TICK_DELAY],
    queued: FxHashSet<(BlockPos, T)>,
}

impl<T: Hash + Eq> TimingWheel<T> {
    fn with_capacity(count: usize) -> Box<Self> {
        let mut wheel = Box::new(Self {
            slots: std::array::from_fn(|_| Vec::new()),
            queued: FxHashSet::default(),
        });
        wheel.queued.reserve(count);
        wheel
    }
}

impl<T: Hash + Eq + Copy> TickQueue<T> {
    const fn new() -> Self {
        Self {
            next: 0,
            storage: TickStorage::Sparse(Vec::new()),
        }
    }

    fn contains(&self, pos: BlockPos, value: T) -> bool {
        match &self.storage {
            TickStorage::Sparse(ticks) => ticks
                .iter()
                .any(|(_, tick)| tick.position == pos && tick.value == value),
            TickStorage::Wheel(wheel) => wheel.queued.contains(&(pos, value)),
        }
    }

    fn schedule(&mut self, tick: &ScheduledTick<T>, sub_tick_order: u64) {
        let offset = tick.delay.saturating_sub(1);
        let slot = self.next.wrapping_add(offset);
        let ordered = OrderedTick {
            priority: tick.priority,
            sub_tick_order,
            position: tick.position,
            value: tick.value,
        };
        match &mut self.storage {
            TickStorage::Wheel(wheel) => {
                if wheel.queued.insert((tick.position, tick.value)) {
                    wheel.slots[usize::from(slot)].push(ordered);
                }
            }
            TickStorage::Sparse(ticks) => {
                if ticks.iter().any(|(_, queued)| {
                    queued.position == tick.position && queued.value == tick.value
                }) {
                    return;
                }
                if ticks.len() < MAX_SPARSE_TICKS {
                    // Insert after all updates due at the same time, even across slot zero.
                    let index =
                        ticks.partition_point(|(due, _)| due.wrapping_sub(self.next) <= offset);
                    ticks.insert(index, (slot, ordered));
                    return;
                }
                let mut wheel = TimingWheel::with_capacity(4 * MAX_SPARSE_TICKS);
                for (due, queued) in ticks.drain(..).chain(std::iter::once((slot, ordered))) {
                    wheel.queued.insert((queued.position, queued.value));
                    wheel.slots[usize::from(due)].push(queued);
                }
                self.storage = TickStorage::Wheel(wheel);
            }
        }
    }

    fn advance(&mut self, out: &mut Vec<OrderedTick<T>>) {
        let due = self.next;
        self.next = self.next.wrapping_add(1);
        match &mut self.storage {
            TickStorage::Sparse(ticks) => {
                let count = ticks.iter().take_while(|(slot, _)| *slot == due).count();
                if count > 0 {
                    out.extend(ticks.drain(..count).map(|(_, tick)| tick));
                }
            }
            TickStorage::Wheel(wheel) => {
                let ticks = &mut wheel.slots[usize::from(due)];
                if ticks.len() == wheel.queued.len() {
                    wheel.queued.clear();
                } else {
                    for tick in ticks.iter() {
                        wheel.queued.remove(&(tick.position, tick.value));
                    }
                }
                out.append(ticks);
            }
        }
    }

    /// Returns whether the queue can be dropped after draining or cancelling ticks.
    fn compact(&mut self) -> bool {
        match &mut self.storage {
            TickStorage::Sparse(ticks) => ticks.is_empty(),
            TickStorage::Wheel(wheel) => {
                let count = wheel.queued.len();
                if count == 0 {
                    return true;
                }
                if count <= SHRINK_AT {
                    let mut ticks = Vec::with_capacity(count);
                    for delay in 0..MAX_TICK_DELAY {
                        let slot = self.next.wrapping_add(delay as u8);
                        let due = &wheel.slots[usize::from(slot)];
                        if !due.is_empty() {
                            ticks.extend(due.iter().cloned().map(|tick| (slot, tick)));
                            if ticks.len() == count {
                                break;
                            }
                        }
                    }
                    self.storage = TickStorage::Sparse(ticks);
                }
                false
            }
        }
    }
}

impl<'a, T: Hash + Eq> ChunkTickScheduler<&'a T> {
    /// Appends the updates due on this step and returns whether any remain
    /// for a later tick. The collector uses this to keep the chunk scheduled.
    pub(crate) fn step_tick(&self, out: &mut Vec<OrderedTick<&'a T>>) -> bool {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(queue) = guard.as_mut() {
            queue.advance(out);
            if queue.compact() {
                *guard = None;
            }
        }
        guard.is_some()
    }

    pub fn schedule_tick(&self, tick: &ScheduledTick<&'a T>, sub_tick_order: u64) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let queue = guard.get_or_insert_with(|| Box::new(TickQueue::new()));
        queue.schedule(tick, sub_tick_order);
    }

    pub fn is_scheduled(&self, pos: BlockPos, value: &T) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .is_some_and(|queue| queue.contains(pos, value))
    }

    /// Removes updates at positions from `min` inclusive to `max` exclusive.
    pub fn clear_area(&self, min: &BlockPos, max: &BlockPos) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(queue) = guard.as_mut() else {
            return;
        };
        let contains = |position: &BlockPos| {
            position.0.x >= min.0.x
                && position.0.x < max.0.x
                && position.0.y >= min.0.y
                && position.0.y < max.0.y
                && position.0.z >= min.0.z
                && position.0.z < max.0.z
        };

        match &mut queue.storage {
            TickStorage::Sparse(ticks) => ticks.retain(|(_, tick)| !contains(&tick.position)),
            TickStorage::Wheel(wheel) => {
                for slot in &mut wheel.slots {
                    slot.retain(|tick| !contains(&tick.position));
                }
                wheel.queued.retain(|(position, _)| !contains(position));
            }
        }
        if queue.compact() {
            *guard = None;
        }
    }

    pub fn has_ticks(&self) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some()
    }

    /// Copies pending updates with their remaining delays for saving the chunk.
    #[must_use]
    pub fn to_vec(&self) -> Vec<ScheduledTick<&'a T>> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(queue) = guard.as_ref() else {
            return Vec::new();
        };
        let saved = |slot: u8, tick: &OrderedTick<&'a T>| ScheduledTick {
            delay: slot.wrapping_sub(queue.next) + 1,
            priority: tick.priority,
            position: tick.position,
            value: tick.value,
        };
        match &queue.storage {
            TickStorage::Sparse(ticks) => ticks
                .iter()
                .map(|(slot, tick)| saved(*slot, tick))
                .collect(),
            TickStorage::Wheel(wheel) => {
                let mut ticks = Vec::with_capacity(wheel.queued.len());
                for delay in 0..MAX_TICK_DELAY {
                    let slot = queue.next.wrapping_add(delay as u8);
                    ticks.extend(
                        wheel.slots[usize::from(slot)]
                            .iter()
                            .map(|tick| saved(slot, tick)),
                    );
                }
                ticks
            }
        }
    }
}

impl<'a, T: Hash + Eq + 'static> FromIterator<ScheduledTick<&'a T>> for ChunkTickScheduler<&'a T> {
    fn from_iter<I: IntoIterator<Item = ScheduledTick<&'a T>>>(iter: I) -> Self {
        let mut queue = TickQueue::new();
        let mut iter = iter.into_iter();
        let Some(first) = iter.next() else {
            return Self::default();
        };
        let remaining = iter.size_hint().0;
        if remaining >= MAX_SPARSE_TICKS {
            queue.storage = TickStorage::Wheel(TimingWheel::with_capacity(remaining + 1));
        }
        queue.schedule(&first, 0);
        for tick in iter {
            queue.schedule(&tick, 0);
        }
        // The saved list can contain duplicates that collapse into a small queue.
        queue.compact();
        Self {
            inner: Mutex::new(Some(Box::new(queue))),
        }
    }
}

impl<T> Default for ChunkTickScheduler<T> {
    fn default() -> Self {
        Self {
            inner: Mutex::new(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tick::TickPriority;

    type Scheduler = ChunkTickScheduler<&'static u8>;

    fn update(id: usize, delay: u8) -> ScheduledTick<&'static u8> {
        let priorities = TickPriority::values();
        ScheduledTick {
            delay,
            priority: priorities[id % priorities.len()],
            position: BlockPos::new((id % 16) as i32, (id / 16) as i32, 0),
            value: &1,
        }
    }

    fn uses_wheel(scheduler: &Scheduler) -> bool {
        let guard = scheduler.inner.lock().unwrap();
        guard
            .as_ref()
            .is_some_and(|queue| matches!(queue.storage, TickStorage::Wheel(_)))
    }

    #[test]
    fn clearing_a_busy_chunk_releases_the_wheel_and_preserves_remaining_delays() {
        let scheduler = Scheduler::default();
        for i in 0..MAX_SPARSE_TICKS {
            scheduler.schedule_tick(&update(i, 3), i as u64);
        }
        scheduler.schedule_tick(&update(0, 0), 100);
        assert!(!uses_wheel(&scheduler));
        let mut extra = update(MAX_SPARSE_TICKS, 2);
        extra.position = BlockPos::new(0, 0, 1);
        scheduler.schedule_tick(&extra, 101);
        assert!(uses_wheel(&scheduler));
        let duplicate = ScheduledTick {
            delay: 0,
            priority: TickPriority::ExtremelyHigh,
            ..extra
        };
        scheduler.schedule_tick(&duplicate, 102);

        let mut due = Vec::new();
        scheduler.step_tick(&mut due);
        assert!(due.is_empty());
        scheduler.clear_area(&BlockPos::new(0, 0, 0), &BlockPos::new(16, 256, 1));
        assert!(!uses_wheel(&scheduler));
        assert!(!scheduler.is_scheduled(update(0, 0).position, &1));
        assert!(scheduler.is_scheduled(extra.position, extra.value));
        scheduler.step_tick(&mut due);
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].sub_tick_order, 101);
        assert_eq!(due[0].priority, extra.priority);
        assert!(!scheduler.has_ticks());

        scheduler.schedule_tick(&extra, 103);
        scheduler.clear_area(&extra.position, &BlockPos::new(1, 1, 2));
        assert!(!scheduler.has_ticks());
    }

    #[test]
    fn loading_duplicate_ticks_keeps_the_first_delay_and_releases_the_wheel() {
        let scheduler = (0..=MAX_SPARSE_TICKS)
            .map(|i| update(0, 7 + i as u8))
            .collect::<Scheduler>();
        assert!(!uses_wheel(&scheduler));
        let saved = scheduler.to_vec();
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[0].delay, 7);
    }

    #[test]
    fn all_delays_match_a_countdown_across_wheel_transitions() {
        let mut scheduler = Scheduler::default();
        let mut pending = Vec::<(ScheduledTick<&u8>, u64)>::new();
        let mut due = Vec::new();
        // Schedule every possible delay just before the slot counter wraps.
        // Reload once with a full wheel and once after it returns to a list.
        for step in 0..(2 * MAX_TICK_DELAY) {
            let additions = match step {
                0 => 1,
                250 => MAX_TICK_DELAY,
                251 | 252 => 8,
                _ => 0,
            };
            for i in 0..additions {
                let delay = if step == 0 { u8::MAX } else { i as u8 };
                let tick = update(if step == 0 { 0 } else { i + 1 }, delay);
                let order = (step * MAX_TICK_DELAY + i) as u64;
                scheduler.schedule_tick(&tick, order);
                if !pending.iter().any(|(queued, _)| {
                    queued.position == tick.position && queued.value == tick.value
                }) {
                    pending.push((tick, order));
                }
            }

            if step == 260 || step == 504 {
                assert_eq!(uses_wheel(&scheduler), step == 260);
                let saved = scheduler.to_vec();
                let mut expected = pending.iter().map(|(tick, _)| tick).collect::<Vec<_>>();
                expected.sort_by_key(|tick| tick.delay);
                assert_eq!(saved.len(), expected.len());
                for (left, right) in saved.iter().zip(expected) {
                    assert_eq!(
                        (left.delay, left.position, left.value, left.priority),
                        (right.delay, right.position, right.value, right.priority)
                    );
                }
                scheduler = saved.into_iter().collect();
                for (_, order) in &mut pending {
                    *order = 0;
                }
            }

            let start = due.len();
            let has_pending = scheduler.step_tick(&mut due);
            let mut expected = Vec::new();
            pending.retain_mut(|(tick, order)| {
                if tick.delay <= 1 {
                    expected.push((tick.position, tick.value, tick.priority, *order));
                    return false;
                }
                tick.delay -= 1;
                true
            });
            let actual = due[start..]
                .iter()
                .map(|tick| {
                    (
                        tick.position,
                        tick.value,
                        tick.priority,
                        tick.sub_tick_order,
                    )
                })
                .collect::<Vec<_>>();
            assert_eq!(actual, expected, "step {step}");
            assert_eq!(has_pending, !pending.is_empty());
            assert_eq!(scheduler.has_ticks(), has_pending);
            if pending.len() <= SHRINK_AT {
                assert!(!uses_wheel(&scheduler));
            }
        }
        assert!(!scheduler.has_ticks());
    }

    #[test]
    fn equal_deadlines_keep_insertion_order_when_a_callback_reschedules() {
        let scheduler = Scheduler::default();
        let first = update(0, 0);
        let mut second = first.clone();
        second.value = &2;
        let mut due = Vec::new();
        scheduler.schedule_tick(&first, 41);
        scheduler.schedule_tick(&second, 40);
        scheduler.step_tick(&mut due);
        scheduler.schedule_tick(&first, 42);
        scheduler.step_tick(&mut due);
        assert_eq!(
            due.iter()
                .map(|tick| (*tick.value, tick.sub_tick_order))
                .collect::<Vec<_>>(),
            [(1, 41), (2, 40), (1, 42)]
        );
    }
}
