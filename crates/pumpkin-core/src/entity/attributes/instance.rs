use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use pumpkin_data::attributes::Attributes;

use super::{Modifier, ModifierOperation};

/// Per-entity attribute instance used at runtime.
#[derive(Debug)]
pub struct AttributeInstance {
    pub base_value: f64,
    pub modifiers: Vec<Modifier>,
    pub permanent_modifiers: Vec<super::ModifierId>,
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
        if !self.dirty.load(Ordering::Relaxed) {
            return f64::from_bits(self.cached_value.load(Ordering::Relaxed));
        }

        let value = attribute.sanitize_value(self.calculate_raw_value());
        self.cached_value.store(value.to_bits(), Ordering::Relaxed);
        self.dirty.store(false, Ordering::Relaxed);

        value
    }

    pub fn value(&self) -> f64 {
        if !self.dirty.load(Ordering::Relaxed) {
            return f64::from_bits(self.cached_value.load(Ordering::Relaxed));
        }

        let mut value = self.calculate_raw_value();
        if value.is_nan() || value.is_infinite() {
            value = self.base_value;
        }

        self.cached_value.store(value.to_bits(), Ordering::Relaxed);
        self.dirty.store(false, Ordering::Relaxed);

        value
    }

    pub fn add_or_replace_modifier(&mut self, modifier: Modifier) {
        if let Some(pos) = self.modifiers.iter().position(|m| m.id == modifier.id) {
            let old = &self.modifiers[pos];
            // Unchanged modifiers do not resync.
            if super::modifier_value(old.amount, old.operation)
                == super::modifier_value(modifier.amount, modifier.operation)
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
        self.add_or_replace_modifier(modifier);
    }

    pub fn remove_modifier(&mut self, id: &str) {
        self.permanent_modifiers
            .retain(|permanent| &**permanent != id);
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
        assert!((instance.value() - 1.25).abs() < f64::EPSILON);
    }

    #[test]
    fn sprinting_modifier_calculation() {
        let mut instance = AttributeInstance::new(0.1);
        assert!((instance.value() - 0.1).abs() < f64::EPSILON);

        let sprinting_mod = Modifier {
            id: "minecraft:sprinting".into(),
            amount: 0.300_000_011_920_928_96,
            operation: ModifierOperation::AddMultipliedTotal,
        };

        instance.add_or_replace_modifier(sprinting_mod);
        let sprinting_value = instance.value();
        // 0.1 * (1.0 + 0.30000001192092896) = 0.1300000011920929
        assert!((sprinting_value - 0.130_000_001_192_092_9).abs() < 1e-9);

        instance.remove_modifier("minecraft:sprinting");
        assert!((instance.value() - 0.1).abs() < f64::EPSILON);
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
        assert!((instance.value() - 15.0).abs() < f64::EPSILON);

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
        assert!((instance.value() - 25.5).abs() < f64::EPSILON);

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
        assert!((instance.value() - 33.66).abs() < 1e-9);
    }

    #[test]
    fn sanitized_value_clamps_to_ranged_attribute_bounds() {
        // ARMOR has bounds 0.0..=30.0
        let mut armor = AttributeInstance::new(10.0);
        armor.add_or_replace_modifier(Modifier {
            id: "overflow".into(),
            amount: 50.0,
            operation: ModifierOperation::AddValue,
        });
        assert!((armor.sanitized_value(&Attributes::ARMOR) - 30.0).abs() < f64::EPSILON);

        armor.add_or_replace_modifier(Modifier {
            id: "underflow".into(),
            amount: -100.0,
            operation: ModifierOperation::AddValue,
        });
        assert!((armor.sanitized_value(&Attributes::ARMOR) - 0.0).abs() < f64::EPSILON);

        // NaN sanitizes to min_value (RangedAttribute::sanitizeValue)
        let nan_instance = AttributeInstance::new(f64::NAN);
        assert!((nan_instance.sanitized_value(&Attributes::MAX_HEALTH) - 1.0).abs() < f64::EPSILON);
    }
}
