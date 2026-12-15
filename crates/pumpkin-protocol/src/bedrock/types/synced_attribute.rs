use crate::serial::PacketWrite;

/// Synchronized numeric entity attribute with min, current, and max bounds.
#[derive(PacketWrite)]
pub struct SyncedAttribute {
    /// Identifier string for the attribute (e.g. `minecraft:health`).
    pub attribute_name: String,
    /// Minimum allowed attribute value.
    pub min_value: f32,
    /// Current active attribute value.
    pub current_value: f32,
    /// Maximum allowed attribute value.
    pub max_value: f32,
}
