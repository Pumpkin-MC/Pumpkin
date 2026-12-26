//! Attribute modifiers as plugins see them: the core borrows its fixed ids and names the
//! operations like vanilla.
use pumpkin_core::entity::attributes::{Modifier, ModifierOperation as CoreOperation};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModifierOperation {
    Add,
    MultiplyBase,
    MultiplyTotal,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AttributeModifier {
    pub id: String,
    pub amount: f64,
    // Through the API alias, so the compiler finds its WIT type.
    pub operation: crate::world_living::ModifierOperation,
}

impl From<CoreOperation> for ModifierOperation {
    fn from(operation: CoreOperation) -> Self {
        match operation {
            CoreOperation::AddValue => Self::Add,
            CoreOperation::AddMultipliedBase => Self::MultiplyBase,
            CoreOperation::AddMultipliedTotal => Self::MultiplyTotal,
        }
    }
}

impl From<ModifierOperation> for CoreOperation {
    fn from(operation: ModifierOperation) -> Self {
        match operation {
            ModifierOperation::Add => Self::AddValue,
            ModifierOperation::MultiplyBase => Self::AddMultipliedBase,
            ModifierOperation::MultiplyTotal => Self::AddMultipliedTotal,
        }
    }
}

impl From<&Modifier> for AttributeModifier {
    fn from(modifier: &Modifier) -> Self {
        Self {
            id: modifier.id.to_string(),
            amount: modifier.amount,
            operation: modifier.operation.into(),
        }
    }
}

impl From<AttributeModifier> for Modifier {
    fn from(modifier: AttributeModifier) -> Self {
        Self {
            id: modifier.id.into(),
            amount: modifier.amount,
            operation: modifier.operation.into(),
        }
    }
}
