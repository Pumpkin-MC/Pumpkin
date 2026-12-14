//! An entity's attribute instances, with their current values readable without a lock.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LockResult, RwLock, RwLockReadGuard, RwLockWriteGuard};

use pumpkin_data::attributes::Attributes;
use rustc_hash::FxHashMap;

use super::{ATTRIBUTE_COUNT, AttributeInstance};

/// A value slot with no current value: absent from the cache, or changed since. A NaN no
/// calculation yields; at worst a value with exactly these bits is recomputed on each read.
const STALE: u64 = u64::MAX;

/// Vanilla `AttributeMap`: the instances behind a lock for changes, plus each attribute's
/// current value as plain atomics indexed by id.
///
/// The values sit together in five cache lines and are read without the lock. A read finds
/// a stale slot only after a change: it then computes the value under the read lock and stores
/// it there. Taking the write lock marks every slot stale before anything can change, and a
/// value is only stored under the read lock, so a slot never goes back to an older value.
pub struct AttributeMap {
    values: [AtomicU64; ATTRIBUTE_COUNT],
    instances: RwLock<FxHashMap<u8, AttributeInstance>>,
}

impl AttributeMap {
    #[must_use]
    pub const fn new(instances: FxHashMap<u8, AttributeInstance>) -> Self {
        Self {
            values: [const { AtomicU64::new(STALE) }; ATTRIBUTE_COUNT],
            instances: RwLock::new(instances),
        }
    }

    /// The instances, for reading.
    pub fn read(&self) -> LockResult<RwLockReadGuard<'_, FxHashMap<u8, AttributeInstance>>> {
        self.instances.read()
    }

    /// The instances, for changing: every cached value is stale until read again.
    pub fn write(&self) -> LockResult<RwLockWriteGuard<'_, FxHashMap<u8, AttributeInstance>>> {
        let guard = self.instances.write();
        for value in &self.values {
            value.store(STALE, Ordering::Relaxed);
        }
        guard
    }

    /// Vanilla `AttributeMap.getValue`: the sanitized value, or the attribute's default when
    /// the entity lacks it. Lock-free unless it changed since the last read.
    pub fn value(&self, attribute: &Attributes) -> f64 {
        let slot = self.values.get(usize::from(attribute.id));
        if let Some(slot) = slot {
            let bits = slot.load(Ordering::Relaxed);
            if bits != STALE {
                return f64::from_bits(bits);
            }
        }
        let instances = self
            .instances
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let value = instances
            .get(&attribute.id)
            .map_or(attribute.default_value, |instance| {
                instance.sanitized_value(attribute)
            });
        // Under the read lock, so no change can have marked it stale meanwhile.
        if let Some(slot) = slot {
            slot.store(value.to_bits(), Ordering::Relaxed);
        }
        value
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::attributes::{Modifier, ModifierOperation};

    #[test]
    fn cached_values_follow_every_change() {
        let mut instances = FxHashMap::default();
        instances.insert(Attributes::ARMOR.id, AttributeInstance::new(4.0));
        let map = AttributeMap::new(instances);

        assert_eq!(map.value(&Attributes::ARMOR).to_bits(), 4.0f64.to_bits());
        // Absent: the attribute's default, cached too.
        assert_eq!(
            map.value(&Attributes::LUCK).to_bits(),
            Attributes::LUCK.default_value.to_bits()
        );

        map.write()
            .unwrap()
            .get_mut(&Attributes::ARMOR.id)
            .unwrap()
            .add_or_replace_modifier(Modifier {
                id: "test:armor".into(),
                amount: 2.0,
                operation: ModifierOperation::Add,
            });
        assert_eq!(map.value(&Attributes::ARMOR).to_bits(), 6.0f64.to_bits());

        map.write()
            .unwrap()
            .insert(Attributes::LUCK.id, AttributeInstance::new(3.0));
        assert_eq!(map.value(&Attributes::LUCK).to_bits(), 3.0f64.to_bits());

        // Sanitized like vanilla: armor is capped at 30.
        {
            let mut instances = map.write().unwrap();
            let armor = instances.get_mut(&Attributes::ARMOR.id).unwrap();
            armor.base_value = 100.0;
            armor.mark_dirty();
        }
        assert_eq!(
            map.value(&Attributes::ARMOR).to_bits(),
            Attributes::ARMOR.max_value.to_bits()
        );
    }

    #[test]
    fn every_attribute_has_a_value_slot() {
        for attribute in Attributes::ALL {
            assert!(
                usize::from(attribute.id) < ATTRIBUTE_COUNT,
                "{}",
                attribute.id
            );
        }
    }
}
