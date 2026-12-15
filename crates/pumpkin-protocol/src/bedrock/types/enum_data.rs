use crate::serial::PacketWrite;

/// A fixed command enum and its allowed option indices.
#[derive(PacketWrite)]
pub struct EnumData {
    /// Name of the enumeration.
    pub name: String,
    /// Indices of valid values pointing into `enum_values`.
    pub values: Vec<u32>,
}
