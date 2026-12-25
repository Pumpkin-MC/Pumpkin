use crate::serial::PacketRead;

/// Action type performed in an entity interaction.
#[derive(Debug, PacketRead)]
#[repr(u8)]
pub enum Action {
    Invalid = 0,
    /// Stop riding a vehicle entity.
    StopRiding = 3,
    /// Continuous interaction position update.
    InteractUpdate = 4,
    /// Open NPC dialog interface.
    NpcOpen = 5,
    /// Open entity inventory (e.g. horse or llama).
    OpenInventory = 6,
}
