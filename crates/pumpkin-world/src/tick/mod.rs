use std::{cmp::Reverse, collections::BinaryHeap, str::FromStr};

use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::{
    math::position::BlockPos,
    resource_location::{FromResourceLocation, ResourceLocation, ToResourceLocation},
};

pub mod order;
pub mod scheduler;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Ord, PartialOrd)]
#[repr(i32)]
pub enum TickPriority {
    ExtremelyHigh = -3,
    VeryHigh = -2,
    High = -1,
    Normal = 0,
    Low = 1,
    VeryLow = 2,
    ExtremelyLow = 3,
}

impl TickPriority {
    #[must_use]
    pub const fn values() -> [Self; 7] {
        [
            Self::ExtremelyHigh,
            Self::VeryHigh,
            Self::High,
            Self::Normal,
            Self::Low,
            Self::VeryLow,
            Self::ExtremelyLow,
        ]
    }
}

impl TickPriority {
    /// Vanilla `TickPriority.byValue`: out of range values clamp to the ends.
    #[must_use]
    pub fn by_value(value: i32) -> Self {
        Self::try_from(value).unwrap_or(if value < Self::ExtremelyHigh as i32 {
            Self::ExtremelyHigh
        } else {
            Self::ExtremelyLow
        })
    }
}

#[derive(Debug)]
pub struct TickPriorityNotFound;

impl TryFrom<i32> for TickPriority {
    type Error = TickPriorityNotFound;
    fn try_from(value: i32) -> Result<Self, Self::Error> {
        match value {
            -3 => Ok(Self::ExtremelyHigh),
            -2 => Ok(Self::VeryHigh),
            -1 => Ok(Self::High),
            0 => Ok(Self::Normal),
            1 => Ok(Self::Low),
            2 => Ok(Self::VeryLow),
            3 => Ok(Self::ExtremelyLow),
            _ => Err(TickPriorityNotFound),
        }
    }
}

#[derive(Clone)]
pub struct ScheduledTick<T> {
    /// Ticks until it runs; saved ticks keep vanilla's signed `t`, negative when overdue.
    pub delay: i32,
    pub priority: TickPriority,
    pub position: BlockPos,
    pub value: T,
}

/// A tick due at `trigger_tick`. Ordered like vanilla `ScheduledTick.DRAIN_ORDER`.
#[derive(Clone)]
pub struct OrderedTick<T> {
    pub trigger_tick: i64,
    pub priority: TickPriority,
    /// Schedule order; loaded ticks are negative so they run first.
    pub sub_tick_order: i64,

    pub position: BlockPos,
    pub value: T,
}

impl<T> OrderedTick<T> {
    pub(crate) const fn key(&self) -> (i64, TickPriority, i64) {
        (self.trigger_tick, self.priority, self.sub_tick_order)
    }
}

impl<T> PartialEq for OrderedTick<T> {
    fn eq(&self, other: &Self) -> bool {
        self.key() == other.key()
    }
}

impl<T> Eq for OrderedTick<T> {}

impl<T> PartialOrd for OrderedTick<T> {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(std::cmp::Ord::cmp(self, other))
    }
}

impl<T> Ord for OrderedTick<T> {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.key().cmp(&other.key())
    }
}

impl<T> ScheduledTick<T>
where
    T: ToResourceLocation,
{
    #[must_use]
    pub fn to_nbt_compound(&self) -> NbtCompound {
        let mut nbt = NbtCompound::new();
        nbt.put_int("x", self.position.0.x);
        nbt.put_int("y", self.position.0.y);
        nbt.put_int("z", self.position.0.z);
        nbt.put_int("t", self.delay);
        nbt.put_int("p", self.priority as i32);
        nbt.put_string("i", self.value.to_resource_location());
        nbt
    }
}

impl<T> ScheduledTick<T>
where
    T: FromResourceLocation,
{
    #[must_use]
    pub fn from_nbt_compound(nbt: &NbtCompound) -> Option<Self> {
        let x = nbt.get_int("x")?;
        let y = nbt.get_int("y")?;
        let z = nbt.get_int("z")?;
        let delay = nbt.get_int("t")?;
        let priority = TickPriority::by_value(nbt.get_int("p")?);
        let res_loc_str = nbt.get_string("i")?;
        let res_loc = ResourceLocation::from_str(res_loc_str).ok()?;
        let value = T::from_resource_location(&res_loc)?;

        Some(Self {
            delay,
            priority,
            position: BlockPos::new(x, y, z),
            value,
        })
    }
}

/// Merges the due ticks of several chunks like vanilla `LevelTicks.drainContainers`: each
/// chunk keeps its own `DRAIN_ORDER`, and chunks take turns by their next tick in
/// `INTRA_TICK_DRAIN_ORDER` (priority, schedule order). Trigger ticks are never compared
/// across chunks. Keeps its buffers between ticks.
pub(crate) struct ChunkTickMerge<T> {
    /// `(next, end)` of each chunk's run in the collected ticks, in chunk visit order.
    runs: Vec<(usize, usize)>,
    heads: BinaryHeap<Reverse<(TickPriority, i64, usize)>>,
    merged: Vec<OrderedTick<T>>,
}

impl<T> Default for ChunkTickMerge<T> {
    fn default() -> Self {
        Self {
            runs: Vec::new(),
            heads: BinaryHeap::new(),
            merged: Vec::new(),
        }
    }
}

impl<T: Clone> ChunkTickMerge<T> {
    /// Marks `start..end` of the collected ticks as one chunk's due ticks.
    pub(crate) fn push_run(&mut self, start: usize, end: usize) {
        if end > start {
            self.runs.push((start, end));
        }
    }

    pub(crate) fn merge(&mut self, ticks: &mut Vec<OrderedTick<T>>) {
        // One chunk is already in order.
        if self.runs.len() > 1 {
            self.merged.clear();
            self.heads.clear();
            for (run, &(start, _)) in self.runs.iter().enumerate() {
                let head = &ticks[start];
                self.heads
                    .push(Reverse((head.priority, head.sub_tick_order, run)));
            }
            while let Some(Reverse((_, _, run))) = self.heads.pop() {
                // Vanilla `drainFromCurrentContainer`: keep draining while not after the
                // best head of the other chunks.
                let next_best = self
                    .heads
                    .peek()
                    .map(|Reverse((priority, order, _))| (*priority, *order));
                let (next, end) = &mut self.runs[run];
                loop {
                    self.merged.push(ticks[*next].clone());
                    *next += 1;
                    if *next == *end {
                        break;
                    }
                    let head = &ticks[*next];
                    let key = (head.priority, head.sub_tick_order);
                    if next_best.is_some_and(|best| key > best) {
                        self.heads.push(Reverse((key.0, key.1, run)));
                        break;
                    }
                }
            }
            std::mem::swap(ticks, &mut self.merged);
        }
        self.runs.clear();
    }
}

#[cfg(test)]
mod merge_tests {
    use super::*;

    fn tick(trigger_tick: i64, priority: TickPriority, sub_tick_order: i64) -> OrderedTick<i64> {
        OrderedTick {
            trigger_tick,
            priority,
            sub_tick_order,
            position: BlockPos::new(0, 0, 0),
            value: sub_tick_order,
        }
    }

    fn merged(chunks: &[&[OrderedTick<i64>]]) -> Vec<i64> {
        let mut ticks = Vec::new();
        let mut merge = ChunkTickMerge::default();
        for chunk in chunks {
            let start = ticks.len();
            ticks.extend_from_slice(chunk);
            merge.push_run(start, ticks.len());
        }
        merge.merge(&mut ticks);
        ticks.iter().map(|tick| tick.value).collect()
    }

    #[test]
    fn same_trigger_merges_by_priority_then_order() {
        use TickPriority::{High, Normal};
        let a = [tick(5, High, 4), tick(5, Normal, 1), tick(5, Normal, 3)];
        let b = [tick(5, High, 2), tick(5, Normal, 0)];
        assert_eq!(merged(&[&a, &b]), [2, 4, 0, 1, 3]);
    }

    #[test]
    fn overdue_tick_does_not_jump_ahead_of_other_chunks() {
        use TickPriority::Normal;
        // Chunk a paused and has an overdue tick, which a global sort would run first.
        let a = [tick(1, Normal, 7), tick(5, Normal, 2)];
        let b = [tick(5, Normal, 3)];
        assert_eq!(merged(&[&a, &b]), [3, 7, 2]);
    }
}
