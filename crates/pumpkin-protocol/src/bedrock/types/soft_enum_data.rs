use crate::serial::PacketWrite;

/// A dynamic command enumeration whose choices can update without resending all commands.
#[derive(Clone, PacketWrite)]
pub struct SoftEnumData {
    /// Name of the dynamic enumeration.
    pub enum_name: String,
    /// Available options within the enumeration.
    pub enum_options: Vec<String>,
}
