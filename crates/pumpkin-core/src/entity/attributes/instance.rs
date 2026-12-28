use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use pumpkin_data::attributes::Attributes;

use super::{Modifier, ModifierId, ModifierOperation, modifier_value};

/// Per-entity attribute instance used at runtime.
#[derive(Debug)]
pub struct AttributeInstance {
    pub base_value: f64,
    /// Changed only through the methods below, which also keep `revisions`.
    pub modifiers: Vec<Modifier>,
    pub permanent_modifiers: Vec<ModifierId>,
    /// When each modifier was last set, see [`Self::modifier_revision`].
    revisions: Vec<(ModifierId, u64)>,
    last_revision: u64,
    pub cached_value: AtomicU64,
    pub dirty: AtomicBool,
    /// Vanilla `AttributeMap.attributesToUpdate` membership, drained by the owner's tick.
    pub updated: AtomicBool,
    /// Vanilla `AttributeMap.attributesToSync` membership, drained by the entity tracker.
    pub synced: AtomicBool,
}

impl AttributeInstance {
    #[must_use]
    pub const fn new(base_value: f64) -> Self {
        Self {
            base_value,
            modifiers: Vec::new(),
            permanent_modifiers: Vec::new(),
            revisions: Vec::new(),
            last_revision: 0,
            cached_value: AtomicU64::new(base_value.to_bits()),
            dirty: AtomicBool::new(true),
            updated: AtomicBool::new(false),
            // A new instance is unknown to clients, like vanilla's `replaceFrom`.
            synced: AtomicBool::new(true),
        }
    }

    /// Invalidates the cached value and queues an attribute update for the owner.
    pub fn mark_dirty(&self) {
        self.dirty.store(true, Ordering::Relaxed);
        self.updated.store(true, Ordering::Relaxed);
        self.synced.store(true, Ordering::Relaxed);
    }

    /// Vanilla `AttributeInstance.calculateValue`, in its order of operations.
    fn calculate_raw_value(&self) -> f64 {
        let of = |operation| {
            self.modifiers
                .iter()
                .filter(move |m| m.operation == operation)
                .map(|m| m.amount)
        };
        let base =
            of(ModifierOperation::AddValue).fold(self.base_value, |base, amount| base + amount);
        let value = of(ModifierOperation::AddMultipliedBase)
            .fold(base, |value, amount| value + base * amount);
        of(ModifierOperation::AddMultipliedTotal)
            .fold(value, |value, amount| value * (1.0 + amount))
    }

    /// Computes and caches the attribute value clamped to `attribute.min_value..=attribute.max_value`
    /// (`AttributeInstance::calculateValue` -> `Attribute::sanitizeValue`).
    pub fn sanitized_value(&self, attribute: &Attributes) -> f64 {
        // Readers share the map's read lock: a clean flag must publish the value stored before it.
        if !self.dirty.load(Ordering::Acquire) {
            return f64::from_bits(self.cached_value.load(Ordering::Relaxed));
        }

        let value = attribute.sanitize_value(self.calculate_raw_value());
        self.cached_value.store(value.to_bits(), Ordering::Relaxed);
        self.dirty.store(false, Ordering::Release);

        value
    }

    /// Adds a modifier that is not saved, also when it replaces one that was, like vanilla's
    /// `removeModifier` and `addTransientModifier`.
    pub fn add_or_replace_modifier(&mut self, modifier: Modifier) {
        self.permanent_modifiers.retain(|id| *id != modifier.id);
        self.add_or_update_modifier(modifier);
    }

    /// Adds a modifier or updates the one with its id, which stays saved if it was, like
    /// vanilla `addOrUpdateTransientModifier`.
    pub fn add_or_update_modifier(&mut self, modifier: Modifier) {
        self.last_revision += 1;
        match self.revisions.iter_mut().find(|(id, _)| *id == modifier.id) {
            Some((_, revision)) => *revision = self.last_revision,
            None => self
                .revisions
                .push((modifier.id.clone(), self.last_revision)),
        }
        if let Some(pos) = self.modifiers.iter().position(|m| m.id == modifier.id) {
            let old = &self.modifiers[pos];
            // Unchanged modifiers do not resync.
            if modifier_value(old.amount, old.operation)
                == modifier_value(modifier.amount, modifier.operation)
            {
                return;
            }
            self.modifiers.remove(pos);
        }
        self.modifiers.push(modifier);
        self.mark_dirty();
    }

    pub fn add_or_replace_permanent_modifier(&mut self, modifier: Modifier) {
        if !self.permanent_modifiers.contains(&modifier.id) {
            self.permanent_modifiers.push(modifier.id.clone());
        }
        self.add_or_update_modifier(modifier);
    }

    /// Changes each time the modifier `id` is set, also to an equal value. `None` without it.
    #[must_use]
    pub fn modifier_revision(&self, id: &str) -> Option<u64> {
        self.revisions
            .iter()
            .find(|(modifier, _)| &**modifier == id)
            .map(|(_, revision)| *revision)
    }

    /// Drops every modifier whose id `keep` rejects.
    pub fn retain_modifiers(&mut self, keep: impl Fn(&str) -> bool) {
        self.permanent_modifiers.retain(|id| keep(id));
        self.revisions.retain(|(id, _)| keep(id));
        let before = self.modifiers.len();
        self.modifiers.retain(|modifier| keep(&modifier.id));
        if self.modifiers.len() != before {
            self.mark_dirty();
        }
    }

    pub fn remove_modifier(&mut self, id: &str) {
        self.permanent_modifiers
            .retain(|permanent| &**permanent != id);
        self.revisions.retain(|(modifier, _)| &**modifier != id);
        if let Some(pos) = self.modifiers.iter().position(|m| &*m.id == id) {
            self.modifiers.swap_remove(pos);
            self.mark_dirty();
        }
    }
}

impl Clone for AttributeInstance {
    fn clone(&self) -> Self {
        Self {
            base_value: self.base_value,
            modifiers: self.modifiers.clone(),
            permanent_modifiers: self.permanent_modifiers.clone(),
            revisions: self.revisions.clone(),
            last_revision: self.last_revision,
            cached_value: AtomicU64::new(self.cached_value.load(Ordering::Relaxed)),
            dirty: AtomicBool::new(self.dirty.load(Ordering::Relaxed)),
            updated: AtomicBool::new(self.updated.load(Ordering::Relaxed)),
            synced: AtomicBool::new(self.synced.load(Ordering::Relaxed)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unchanged_modifiers_do_not_resync() {
        let modifier = |amount| Modifier {
            id: "test:boost".into(),
            amount,
            operation: ModifierOperation::AddValue,
        };
        let mut instance = AttributeInstance::new(1.0);
        instance.add_or_replace_modifier(modifier(0.5));
        instance.synced.store(false, Ordering::Relaxed);

        instance.add_or_replace_modifier(modifier(0.5));
        instance.remove_modifier("test:absent");
        assert!(!instance.synced.load(Ordering::Relaxed));

        instance.add_or_replace_modifier(modifier(0.25));
        assert!(instance.synced.load(Ordering::Relaxed));
        assert!((instance.sanitized_value(&Attributes::MAX_HEALTH) - 1.25).abs() < f64::EPSILON);

        // Promoting it to permanent keeps the value, so it does not resync either.
        instance.synced.store(false, Ordering::Relaxed);
        instance.add_or_replace_permanent_modifier(modifier(0.25));
        assert!(!instance.synced.load(Ordering::Relaxed));
        assert_eq!(instance.permanent_modifiers, ["test:boost"]);

        // Nor does a transient one taking its place, which is not saved.
        instance.add_or_replace_modifier(modifier(0.25));
        assert!(!instance.synced.load(Ordering::Relaxed));
        assert!(instance.permanent_modifiers.is_empty());
    }

    #[test]
    fn attribute_modifier_operations() {
        let mut instance = AttributeInstance::new(10.0);

        // ADD: 10.0 + 2.0 + 3.0 = 15.0
        instance.add_or_replace_modifier(Modifier {
            id: "add_1".into(),
            amount: 2.0,
            operation: ModifierOperation::AddValue,
        });
        instance.add_or_replace_modifier(Modifier {
            id: "add_2".into(),
            amount: 3.0,
            operation: ModifierOperation::AddValue,
        });
        assert!((instance.sanitized_value(&Attributes::MAX_HEALTH) - 15.0).abs() < f64::EPSILON);

        // MULTIPLY_BASE: 15.0 * (1.0 + 0.5 + 0.2) = 15.0 * 1.7 = 25.5
        instance.add_or_replace_modifier(Modifier {
            id: "mul_base_1".into(),
            amount: 0.5,
            operation: ModifierOperation::AddMultipliedBase,
        });
        instance.add_or_replace_modifier(Modifier {
            id: "mul_base_2".into(),
            amount: 0.2,
            operation: ModifierOperation::AddMultipliedBase,
        });
        assert!((instance.sanitized_value(&Attributes::MAX_HEALTH) - 25.5).abs() < f64::EPSILON);

        // MULTIPLY_TOTAL: 25.5 * (1.0 + 0.1) * (1.0 + 0.2) = 25.5 * 1.1 * 1.2 = 33.66
        instance.add_or_replace_modifier(Modifier {
            id: "mul_total_1".into(),
            amount: 0.1,
            operation: ModifierOperation::AddMultipliedTotal,
        });
        instance.add_or_replace_modifier(Modifier {
            id: "mul_total_2".into(),
            amount: 0.2,
            operation: ModifierOperation::AddMultipliedTotal,
        });
        assert!((instance.sanitized_value(&Attributes::MAX_HEALTH) - 33.66).abs() < 1e-9);
    }
}
