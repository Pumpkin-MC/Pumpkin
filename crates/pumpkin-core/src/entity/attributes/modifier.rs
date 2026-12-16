use pumpkin_data::attributes::Attributes;
use std::borrow::Cow;

use super::AttributeInstance;

/// How a modifier changes its attribute: the data component's own `Operation`, with its
/// numeric ids and vanilla names.
pub use pumpkin_data::data_component_impl::Operation as ModifierOperation;

/// A modifier's amount and operation, compared bit for bit: equal values mean re-adding the
/// modifier changes nothing, so it neither resyncs nor asks plugins.
pub(super) const fn modifier_value(
    amount: f64,
    operation: ModifierOperation,
) -> (u64, ModifierOperation) {
    (amount.to_bits(), operation)
}

/// A modifier removal plugins approved, with the modifier as they saw it (`None`: absent).
#[must_use]
pub struct ApprovedRemoval(pub(super) Option<(u64, ModifierOperation)>);

impl ApprovedRemoval {
    /// Removes the modifier `id` from `instance` if it is still the one approved. `false` when
    /// it changed since the approval; an approval with nothing to remove counts as done.
    pub(super) fn commit(&self, instance: &mut AttributeInstance, id: &str) -> bool {
        let Some(approved) = self.0 else {
            return true;
        };
        let unchanged = instance.modifiers.iter().any(|modifier| {
            &*modifier.id == id && modifier_value(modifier.amount, modifier.operation) == approved
        });
        if unchanged {
            instance.remove_modifier(id);
        }
        unchanged
    }
}

/// A modifier id: borrowed for the fixed ids of code and data (no allocation), owned only
/// for ids built at runtime or read from saves and plugins.
pub type ModifierId = Cow<'static, str>;

#[derive(Clone, Debug, PartialEq)]
pub struct Modifier {
    pub id: ModifierId,
    pub amount: f64,
    pub operation: ModifierOperation,
}

/// A modifier with a fixed id that an entity switches on and off, e.g. sprinting speed.
#[derive(Clone, Copy, Debug)]
pub struct ModifierSpec {
    pub attribute: &'static Attributes,
    pub id: &'static str,
    pub amount: f64,
    pub operation: ModifierOperation,
    /// Saved with the entity.
    pub permanent: bool,
}

impl ModifierSpec {
    #[must_use]
    pub const fn new(
        attribute: &'static Attributes,
        id: &'static str,
        amount: f64,
        operation: ModifierOperation,
    ) -> Self {
        Self {
            attribute,
            id,
            amount,
            operation,
            permanent: false,
        }
    }

    #[must_use]
    pub const fn permanent(mut self) -> Self {
        self.permanent = true;
        self
    }

    /// The modifier with `amount` in place of the default one.
    #[must_use]
    pub const fn modifier(&self, amount: f64) -> Modifier {
        Modifier {
            id: Cow::Borrowed(self.id),
            amount,
            operation: self.operation,
        }
    }
}
