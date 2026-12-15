use crate::{bedrock::types::AttributeModifier, serial::PacketWrite};

/// Detailed specification of an entity attribute and its active modifiers.
#[derive(PacketWrite)]
pub struct AttributeData {
    /// Minimum value the attribute can reach.
    pub min_value: f32,
    /// Maximum value the attribute can reach.
    pub max_value: f32,
    /// Current calculated attribute value.
    pub current_value: f32,
    /// Base minimum default value.
    pub default_min_value: f32,
    /// Base maximum default value.
    pub default_max_value: f32,
    /// Base default value without modifiers.
    pub default_value: f32,
    /// Identifier string for the attribute (e.g. `minecraft:health`).
    pub name: String,
    /// Active modifiers altering this attribute.
    pub modifiers: Vec<AttributeModifier>,
}
