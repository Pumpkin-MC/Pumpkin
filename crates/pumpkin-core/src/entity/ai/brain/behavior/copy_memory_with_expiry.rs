use rand::RngExt;

use super::super::BrainTick;
use super::super::memory::{MemoryModuleType, MemoryStatus, MemoryValue};
use super::OneShot;

#[must_use]
pub fn create<T: MemoryValue + Clone>(
    predicate: impl Fn(&BrainTick<'_>) -> bool + Send + Sync + 'static,
    source: MemoryModuleType<T>,
    target: MemoryModuleType<T>,
    min_ticks: i32,
    max_ticks: i32,
) -> OneShot {
    OneShot::new(
        "CopyMemoryWithExpiry",
        vec![
            (source.id(), MemoryStatus::ValuePresent),
            (target.id(), MemoryStatus::ValueAbsent),
        ],
        move |tick| {
            if !predicate(tick) {
                return false;
            }
            let Some(value) = tick.state.get(source).cloned() else {
                return false;
            };
            let expiry = i64::from(tick.mob.get_random().random_range(min_ticks..=max_ticks));
            tick.state.set_with_expiry(target, value, expiry);
            true
        },
    )
}
