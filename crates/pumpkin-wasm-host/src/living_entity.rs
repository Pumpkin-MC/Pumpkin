use crate::pumpkin::plugin::damage_types::DamageType as WitDamageType;

use pumpkin_data::damage::DamageType;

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
