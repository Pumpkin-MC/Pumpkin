// Last verified for v2259

use pumpkin_macros::packet;
use pumpkin_nbt::compound::NbtCompound;

use crate::{bedrock::types::ActorUniqueID, serial::PacketWrite};

/// Bedrock container type of horse and llama screens.
pub const HORSE_CONTAINER_TYPE: u8 = 12;

/// Opens a mount equipment screen (horse, llama) on the client.
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/update-equip-packet/>
#[derive(PacketWrite)]
#[packet(81)]
pub struct CUpdateEquip {
    pub container_id: u8,
    pub container_type: u8,
    #[serial(varint)]
    pub size: i32,
    pub entity_unique_id: ActorUniqueID,
    /// Network NBT with a `slots` list describing the equipment slots.
    pub data: NbtCompound,
}
