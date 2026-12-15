use crate::serial::PacketWrite;

/// Restricts specific enum values based on constraints.
#[derive(Clone, PacketWrite)]
pub struct ConstrainedValueData {
    /// Symbol of the enum value being constrained.
    pub enum_value_symbol: u32,
    /// Symbol of the enum containing the value.
    pub enum_symbol: u32,
    /// Indices of constraints applied.
    pub constraint_indices: Vec<u8>,
}
