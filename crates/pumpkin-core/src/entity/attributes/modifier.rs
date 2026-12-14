use pumpkin_data::attributes::Attributes;
use std::borrow::Cow;

#[derive(Clone, Debug, Copy, PartialEq, Eq)]
#[repr(i8)]
pub enum ModifierOperation {
    Add = 0,           // add value
    MultiplyBase = 1,  // multiply base (base * (1 + x))
    MultiplyTotal = 2, // multiply total (applied last)
}

impl ModifierOperation {
    pub(super) const fn name(self) -> &'static str {
        match self {
            Self::Add => "add_value",
            Self::MultiplyBase => "add_multiplied_base",
            Self::MultiplyTotal => "add_multiplied_total",
        }
    }

    pub(super) fn from_name(name: &str) -> Option<Self> {
        match name {
            "add_value" => Some(Self::Add),
            "add_multiplied_base" => Some(Self::MultiplyBase),
            "add_multiplied_total" => Some(Self::MultiplyTotal),
            _ => None,
        }
    }
}

impl From<pumpkin_data::data_component_impl::Operation> for ModifierOperation {
    fn from(operation: pumpkin_data::data_component_impl::Operation) -> Self {
        use pumpkin_data::data_component_impl::Operation;
        match operation {
            Operation::AddValue => Self::Add,
            Operation::AddMultipliedBase => Self::MultiplyBase,
            Operation::AddMultipliedTotal => Self::MultiplyTotal,
        }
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
