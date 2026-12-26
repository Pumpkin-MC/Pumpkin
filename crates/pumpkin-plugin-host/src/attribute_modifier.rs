//! Attribute modifiers as plugins see them. The core borrows its fixed ids.
use pumpkin_core::entity::attributes::Modifier;

#[derive(Clone, Debug, PartialEq)]
pub struct AttributeModifier {
    pub id: String,
    pub amount: f64,
    // Through the API alias, so the compiler finds its WIT type.
    pub operation: crate::world_living::ModifierOperation,
}

impl From<&Modifier> for AttributeModifier {
    fn from(modifier: &Modifier) -> Self {
        Self {
            id: modifier.id.to_string(),
            amount: modifier.amount,
            operation: modifier.operation,
        }
    }
}

impl From<AttributeModifier> for Modifier {
    fn from(modifier: AttributeModifier) -> Self {
        Self {
            id: modifier.id.into(),
            amount: modifier.amount,
            operation: modifier.operation,
        }
    }
}
