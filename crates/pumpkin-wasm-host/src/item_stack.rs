use super::common::WitNbtTree;
use crate::pumpkin::plugin::attributes::{
    Attribute as WitAttribute, ModifierOperation as WitModifierOperation,
};
use crate::pumpkin::plugin::enchantments::Enchantment as WitEnchantment;
use pumpkin_core::entity::attributes::ModifierOperation;
use pumpkin_data::{Enchantment, attributes::Attributes};
use pumpkin_nbt::tag::NbtTag;
use pumpkin_plugin_host::common::NbtTree;

impl From<WitNbtTree> for Result<NbtTag, String> {
    fn from(tree: WitNbtTree) -> Self {
        NbtTag::try_from(&NbtTree::from(tree))
    }
}

impl From<NbtTag> for WitNbtTree {
    fn from(tag: NbtTag) -> Self {
        NbtTree::from(tag).into()
    }
}

impl From<WitEnchantment> for &'static Enchantment {
    fn from(value: WitEnchantment) -> Self {
        Enchantment::from_id(value as u8).expect("valid enchantment ID")
    }
}

impl From<&'static Enchantment> for WitEnchantment {
    fn from(value: &'static Enchantment) -> Self {
        // SAFETY: The WIT enum is generated in internal ID order.
        unsafe { std::mem::transmute(value.id) }
    }
}

impl From<&'static Attributes> for WitAttribute {
    fn from(value: &'static Attributes) -> Self {
        // SAFETY: The WIT enum is generated in internal ID order.
        unsafe { std::mem::transmute(value.id) }
    }
}

// The published names differ from vanilla's, which the core uses.
impl From<WitModifierOperation> for ModifierOperation {
    fn from(value: WitModifierOperation) -> Self {
        match value {
            WitModifierOperation::Add => Self::AddValue,
            WitModifierOperation::MultiplyBase => Self::AddMultipliedBase,
            WitModifierOperation::MultiplyTotal => Self::AddMultipliedTotal,
        }
    }
}

impl From<ModifierOperation> for WitModifierOperation {
    fn from(value: ModifierOperation) -> Self {
        match value {
            ModifierOperation::AddValue => Self::Add,
            ModifierOperation::AddMultipliedBase => Self::MultiplyBase,
            ModifierOperation::AddMultipliedTotal => Self::MultiplyTotal,
        }
    }
}
