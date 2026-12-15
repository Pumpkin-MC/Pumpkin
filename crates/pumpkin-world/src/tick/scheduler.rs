use std::{
    cmp::Reverse,
    collections::BinaryHeap,
    sync::{
        Mutex,
        atomic::{AtomicI64, Ordering},
    },
};

use pumpkin_util::math::position::BlockPos;
use rustc_hash::FxHashSet;

use crate::tick::{OrderedTick, ScheduledTick, saved_delay};

/// Scheduled ticks of one chunk, like vanilla `LevelChunkTicks`.
///
/// Ticks carry an absolute trigger tick, so a chunk that stops ticking keeps its overdue
/// ticks and runs them once it ticks again. Buffers keep their capacity when they drain.
pub struct ChunkTickScheduler<T> {
    inner: Mutex<ChunkTickSchedulerInner<T>>,
    /// Level tick of the last schedule or step, used to save delays.
    now: AtomicI64,
}

struct ChunkTickSchedulerInner<T> {
    queue: BinaryHeap<Reverse<OrderedTick<T>>>,
    queued_ticks: FxHashSet<(BlockPos, T)>,
    /// Loaded ticks waiting for the level tick, vanilla `LevelChunkTicks.pendingTicks`.
    pending: Vec<ScheduledTick<T>>,
}

impl<T: Copy> ChunkTickSchedulerInner<T> {
    /// Vanilla `LevelChunkTicks.unpack`: loaded ticks run before new ones.
    fn unpack(&mut self, now: i64) {
        if self.pending.is_empty() {
            return;
        }
        let first = -(self.pending.len() as i64);
        for (sub_tick_order, tick) in (first..).zip(self.pending.drain(..)) {
            self.queue.push(Reverse(OrderedTick {
                trigger_tick: now + i64::from(tick.delay),
                priority: tick.priority,
                sub_tick_order,
                position: tick.position,
                value: tick.value,
            }));
        }
    }
}

impl<'a, T: std::hash::Hash + Eq> ChunkTickScheduler<&'a T> {
    fn lock(&self) -> std::sync::MutexGuard<'_, ChunkTickSchedulerInner<&'a T>> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Moves the ticks due at `now` to `out`, in `(trigger, priority, sub_tick_order)` order.
    pub fn step_tick(&self, now: i64, out: &mut Vec<OrderedTick<&'a T>>) {
        self.now.store(now, Ordering::Relaxed);
        let mut inner = self.lock();
        inner.unpack(now);
        while inner
            .queue
            .peek()
            .is_some_and(|Reverse(tick)| tick.trigger_tick <= now)
        {
            if let Some(Reverse(tick)) = inner.queue.pop() {
                inner.queued_ticks.remove(&(tick.position, tick.value));
                out.push(tick);
            }
        }
    }

    /// Advances the save clock of a chunk that doesn't tick, without running anything.
    pub fn advance_clock(&self, now: i64) {
        self.now.store(now, Ordering::Relaxed);
        self.lock().unpack(now);
    }

    pub fn schedule_tick(&self, tick: &ScheduledTick<&'a T>, now: i64, sub_tick_order: i64) {
        self.now.fetch_max(now, Ordering::Relaxed);
        let mut inner = self.lock();
        inner.unpack(now);
        if inner.queued_ticks.insert((tick.position, tick.value)) {
            inner.queue.push(Reverse(OrderedTick {
                trigger_tick: now + i64::from(tick.delay),
                priority: tick.priority,
                sub_tick_order,
                position: tick.position,
                value: tick.value,
            }));
        }
    }

    pub fn is_scheduled(&self, pos: BlockPos, value: &T) -> bool {
        self.lock().queued_ticks.contains(&(pos, value))
    }

    pub fn clear_area(&self, min: &BlockPos, max: &BlockPos) {
        let contains = |position: &BlockPos| {
            position.0.x >= min.0.x
                && position.0.x < max.0.x
                && position.0.y >= min.0.y
                && position.0.y < max.0.y
                && position.0.z >= min.0.z
                && position.0.z < max.0.z
        };

        let mut inner = self.lock();
        inner
            .queue
            .retain(|Reverse(tick)| !contains(&tick.position));
        inner.pending.retain(|tick| !contains(&tick.position));
        inner
            .queued_ticks
            .retain(|(position, _)| !contains(position));
    }

    pub fn has_ticks(&self) -> bool {
        !self.lock().queued_ticks.is_empty()
    }

    /// Ticks to save, in run order, with delays from the last known level tick.
    #[must_use]
    pub fn to_vec(&self) -> Vec<ScheduledTick<&'a T>> {
        let now = self.now.load(Ordering::Relaxed);
        let inner = self.lock();
        let mut ticks: Vec<_> = inner.queue.iter().map(|Reverse(tick)| tick).collect();
        ticks.sort_unstable();

        let mut res = inner.pending.clone();
        res.extend(ticks.into_iter().map(|tick| ScheduledTick {
            // Overdue ticks save as 0 and run right after loading.
            delay: saved_delay((tick.trigger_tick - now).clamp(0, i64::from(u8::MAX)) as i32),
            priority: tick.priority,
            position: tick.position,
            value: tick.value,
        }));
        res
    }
}

impl<'a, T: std::hash::Hash + Eq + 'static> FromIterator<ScheduledTick<&'a T>>
    for ChunkTickScheduler<&'a T>
{
    /// Loaded ticks stay pending until the level tick is known.
    fn from_iter<I: IntoIterator<Item = ScheduledTick<&'a T>>>(iter: I) -> Self {
        let scheduler = Self::default();
        {
            let mut inner = scheduler.lock();
            for tick in iter {
                if inner.queued_ticks.insert((tick.position, tick.value)) {
                    inner.pending.push(tick);
                }
            }
        }
        scheduler
    }
}

impl<T> Default for ChunkTickScheduler<T> {
    fn default() -> Self {
        Self {
            inner: Mutex::new(ChunkTickSchedulerInner {
                queue: BinaryHeap::new(),
                queued_ticks: FxHashSet::default(),
                pending: Vec::new(),
            }),
            now: AtomicI64::new(0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tick::TickPriority;

    static A: u8 = 0;
    static B: u8 = 1;

    #[expect(
        clippy::trivially_copy_pass_by_ref,
        reason = "the scheduler keys on static refs"
    )]
    fn tick(x: i32, delay: u8, value: &'static u8) -> ScheduledTick<&'static u8> {
        ScheduledTick {
            delay,
            priority: TickPriority::Normal,
            position: BlockPos::new(x, 0, 0),
            value,
        }
    }

    fn step(scheduler: &ChunkTickScheduler<&'static u8>, now: i64) -> Vec<i32> {
        let mut out = Vec::new();
        scheduler.step_tick(now, &mut out);
        out.iter().map(|t| t.position.0.x).collect()
    }

    #[test]
    fn due_ticks_run_in_priority_then_schedule_order() {
        let scheduler = ChunkTickScheduler::default();
        scheduler.schedule_tick(&tick(1, 2, &A), 10, 5);
        scheduler.schedule_tick(&tick(2, 2, &A), 10, 3);
        let mut high = tick(3, 2, &A);
        high.priority = TickPriority::High;
        scheduler.schedule_tick(&high, 10, 9);
        assert!(step(&scheduler, 11).is_empty());
        assert_eq!(step(&scheduler, 12), vec![3, 2, 1]);
        assert!(!scheduler.has_ticks());
    }

    #[test]
    fn a_position_holds_one_tick_per_value() {
        let scheduler = ChunkTickScheduler::default();
        scheduler.schedule_tick(&tick(1, 2, &A), 0, 0);
        scheduler.schedule_tick(&tick(1, 5, &A), 0, 1);
        scheduler.schedule_tick(&tick(1, 5, &B), 0, 2);
        assert!(scheduler.is_scheduled(BlockPos::new(1, 0, 0), &A));
        assert_eq!(step(&scheduler, 2), vec![1]);
        assert!(!scheduler.is_scheduled(BlockPos::new(1, 0, 0), &A));
        assert!(scheduler.is_scheduled(BlockPos::new(1, 0, 0), &B));
    }

    #[test]
    fn overdue_ticks_run_when_the_chunk_ticks_again() {
        let scheduler = ChunkTickScheduler::default();
        scheduler.schedule_tick(&tick(1, 1, &A), 0, 0);
        scheduler.schedule_tick(&tick(2, 3, &A), 0, 1);
        scheduler.schedule_tick(&tick(3, 200, &A), 0, 2);
        scheduler.advance_clock(50);
        assert_eq!(step(&scheduler, 51), vec![1, 2]);
        assert_eq!(scheduler.to_vec()[0].delay, 149);
    }

    #[test]
    fn loaded_ticks_run_before_new_ones_in_saved_order() {
        let saved = ChunkTickScheduler::default();
        saved.schedule_tick(&tick(1, 4, &A), 0, 7);
        saved.schedule_tick(&tick(2, 4, &A), 0, 3);
        saved.schedule_tick(&tick(3, 2, &A), 0, 9);
        let loaded: ChunkTickScheduler<_> = saved.to_vec().into_iter().collect();
        assert!(loaded.is_scheduled(BlockPos::new(1, 0, 0), &A));
        loaded.schedule_tick(&tick(4, 4, &A), 100, 0);
        assert_eq!(step(&loaded, 102), vec![3]);
        assert_eq!(step(&loaded, 104), vec![2, 1, 4]);
    }

    #[test]
    fn draining_keeps_the_buffers() {
        let scheduler = ChunkTickScheduler::default();
        for x in 0..64 {
            scheduler.schedule_tick(&tick(x, 1, &A), 0, i64::from(x));
        }
        assert_eq!(step(&scheduler, 1).len(), 64);
        let inner = scheduler.lock();
        assert!(inner.queue.capacity() >= 64);
        assert!(inner.queued_ticks.capacity() >= 64);
    }
}
