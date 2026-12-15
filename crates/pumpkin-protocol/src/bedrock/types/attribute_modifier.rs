use crate::serial::PacketWrite;

/// An attribute modifier that adjusts an attribute by addition or multiplication.
#[derive(PacketWrite)]
pub struct AttributeModifier {
    /// Unique identifier for the modifier.
    pub id: String,
    /// Human-readable modifier name.
    pub name: String,
    /// Numeric modifier amount.
    pub amount: f32,
    /// Mathematical operation (addition, multiply base, multiply total).
    pub operation: i32,
    /// Modifier operand type index.
    pub operand: i32,
    /// Whether the modifier persists across save/load sessions.
    pub is_serializable: bool,
}
