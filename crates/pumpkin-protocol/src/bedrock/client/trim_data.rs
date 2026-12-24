use crate::serial::PacketWrite;
use pumpkin_macros::packet;

/// An armor trim pattern and the smithing template that applies it.
#[derive(Clone, Debug, PartialEq, Eq, PacketWrite)]
pub struct TrimPattern {
    /// Identifier of the smithing template item.
    pub item_name: String,
    /// Pattern name without a namespace.
    pub pattern_id: String,
}

/// An armor trim material and the item that applies it.
#[derive(Clone, Debug, PartialEq, Eq, PacketWrite)]
pub struct TrimMaterial {
    /// Material name without a namespace.
    pub material_id: String,
    /// Text format code of the tooltip color.
    pub color: String,
    /// Identifier of the material item.
    pub item_name: String,
}

/// Sent by the server before the recipes so the smithing table can show armor trims.
#[derive(Clone, Debug, PartialEq, Eq, PacketWrite)]
#[packet(302)]
pub struct CTrimData {
    /// Every known trim pattern.
    pub patterns: Vec<TrimPattern>,
    /// Every known trim material.
    pub materials: Vec<TrimMaterial>,
}
