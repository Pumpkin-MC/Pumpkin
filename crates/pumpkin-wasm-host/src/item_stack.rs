use super::common::{WitNbtTree, from_wit_nbt_tree, to_wit_nbt_tree};
use super::living_entity::{from_wit_modifier_op, to_wit_modifier_op};
use crate::pumpkin::plugin::attributes::{
    Attribute as WitAttribute, AttributeModifier as WitAttributeModifier,
};
use crate::pumpkin::plugin::enchantments::Enchantment as WitEnchantment;
use pumpkin_core::entity::attributes::Modifier;
use pumpkin_data::{Enchantment, attributes::Attributes};
use pumpkin_nbt::tag::NbtTag;

pub(crate) fn to_wit_enchantment(id: &Enchantment) -> WitEnchantment {
    // SAFETY: WIT enum is generated in the same order as the internal enum
    unsafe { std::mem::transmute(id.id) }
}

pub(crate) fn from_wit_enchantment(id: WitEnchantment) -> &'static Enchantment {
    // SAFETY: WIT enum is generated in the same order as the internal enum
    Enchantment::from_id(id as u8).expect("valid enchantment ID")
}

#[must_use]
pub fn to_wit_attribute(attr: &Attributes) -> WitAttribute {
    // SAFETY: WIT enum is generated in the same order as the internal ID
    unsafe { std::mem::transmute(attr.id) }
}

impl From<WitNbtTree> for Result<NbtTag, String> {
    fn from(tree: WitNbtTree) -> Self {
        from_wit_nbt_tree(&tree)
    }
}

impl From<NbtTag> for WitNbtTree {
    fn from(tag: NbtTag) -> Self {
        to_wit_nbt_tree(tag)
    }
}

impl From<WitEnchantment> for &'static Enchantment {
    fn from(value: WitEnchantment) -> Self {
        from_wit_enchantment(value)
    }
}

impl From<&'static Enchantment> for WitEnchantment {
    fn from(value: &'static Enchantment) -> Self {
        to_wit_enchantment(value)
    }
}

impl From<&'static Attributes> for WitAttribute {
    fn from(value: &'static Attributes) -> Self {
        to_wit_attribute(value)
    }
}

impl From<WitAttributeModifier> for Modifier {
    fn from(value: WitAttributeModifier) -> Self {
        Self {
            id: value.id,
            amount: value.amount,
            operation: from_wit_modifier_op(value.operation),
        }
    }
}

impl From<Modifier> for WitAttributeModifier {
    fn from(value: Modifier) -> Self {
        Self {
            id: value.id,
            amount: value.amount,
            operation: to_wit_modifier_op(value.operation),
        }
    }
}
