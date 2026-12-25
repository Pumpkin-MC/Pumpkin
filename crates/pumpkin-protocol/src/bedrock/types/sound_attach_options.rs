use crate::{codec::var_ulong::VarULong, serial::PacketWrite};

/// Options to attach a playing sound to an entity so its position follows the entity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PacketWrite)]
pub struct SoundAttachOptions {
    pub entity_runtime_id: VarULong,
}
