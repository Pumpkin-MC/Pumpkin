use pumpkin_nbt::NbtCompound;

use crate::serial::PacketWrite;

/// An entry for a custom block registered on the server.
///
/// The runtime ID of these custom block entries is based on their alphabetic index
/// within the registered block palette.
#[derive(Clone, Debug, PartialEq, PacketWrite)]
pub struct BlockProperty {
    /// Name or identifier of the custom block (e.g. `namespace:block`).
    pub name: String,
    /// NBT compound containing properties defining the unique block state.
    pub properties: NbtCompound,
}

impl BlockProperty {
    /// Constructs a new custom block property entry.
    #[must_use]
    pub fn new(name: impl Into<String>, properties: NbtCompound) -> Self {
        Self {
            name: name.into(),
            properties,
        }
    }
}
