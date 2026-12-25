// Last verified for v2259

use crate::{
    bedrock::{network_item::NetworkItemStackDescriptor, types::ActorRuntimeID},
    serial::{PacketRead, PacketWrite},
};
use pumpkin_macros::packet;

/// Synchronizes the item equipped by a player or mob.
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/mob-equipment-packet/>
#[derive(PacketRead, PacketWrite, Debug)]
#[packet(31)]
pub struct BMobEquipment {
    /// Runtime entity ID of the equipped actor.
    pub target_runtime_id: ActorRuntimeID,
    /// Item descriptor for the equipped item stack.
    pub item: NetworkItemStackDescriptor,
    /// Slot index within the container.
    pub slot: u8,
    /// Currently selected hotbar slot.
    pub selected_slot: u8,
    /// Container identifier (e.g. inventory or armor).
    pub container_id: u8,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::var_ulong::VarULong;
    use std::io::Cursor;

    #[test]
    fn mob_equipment_reads_network_item_stack_descriptor() {
        let item = NetworkItemStackDescriptor::default();
        let mut encoded = Vec::new();
        VarULong(42).write(&mut encoded).unwrap();
        item.write(&mut encoded).unwrap();
        [3u8, 4, 5].write(&mut encoded).unwrap();

        let mut reader = Cursor::new(&encoded);
        let packet = BMobEquipment::read(&mut reader).unwrap();

        assert_eq!(packet.target_runtime_id.0, 42);
        assert_eq!(packet.item.id, 0);
        assert_eq!(packet.slot, 3);
        assert_eq!(packet.selected_slot, 4);
        assert_eq!(packet.container_id, 5);
        assert_eq!(reader.position(), encoded.len() as u64);
        let mut written = Vec::new();
        packet.write(&mut written).unwrap();
        assert_eq!(written, encoded);
    }
}
