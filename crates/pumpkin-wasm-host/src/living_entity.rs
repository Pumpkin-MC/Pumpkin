use crate::pumpkin::plugin::{
    attributes::ModifierOperation as WitModifierOperation,
    damage_types::DamageType as WitDamageType,
};

use pumpkin_core::entity::attributes::ModifierOperation;
use pumpkin_data::damage::DamageType;

impl From<WitModifierOperation> for ModifierOperation {
    fn from(op: WitModifierOperation) -> Self {
        match op {
            WitModifierOperation::Add => Self::Add,
            WitModifierOperation::MultiplyBase => Self::MultiplyBase,
            WitModifierOperation::MultiplyTotal => Self::MultiplyTotal,
        }
    }
}

impl From<ModifierOperation> for WitModifierOperation {
    fn from(op: ModifierOperation) -> Self {
        match op {
            ModifierOperation::Add => Self::Add,
            ModifierOperation::MultiplyBase => Self::MultiplyBase,
            ModifierOperation::MultiplyTotal => Self::MultiplyTotal,
        }
    }
}

impl From<DamageType> for WitDamageType {
    fn from(value: DamageType) -> Self {
        // SAFETY: WIT enum is generated in the same order as the internal enum / id
        unsafe { std::mem::transmute(value.id) }
    }
}

impl From<WitDamageType> for DamageType {
    fn from(value: WitDamageType) -> Self {
        Self::from_id(value as u8).unwrap_or(Self::GENERIC)
    }
}
