use crate::serial::PacketWrite;

/// Options to attach a playing sound to an entity so its position follows the entity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PacketWrite)]
pub struct SoundAttachOptions {
    #[serial(varint)]
    pub entity_runtime_id: u64,
}
