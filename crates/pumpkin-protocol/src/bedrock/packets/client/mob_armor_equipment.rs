// Last verified for v2259

use pumpkin_macros::packet;

use crate::{
    bedrock::{network_item::NetworkItemStackDescriptor, types::ActorRuntimeID},
    serial::PacketWrite,
};

/// Sent by the server to synchronize the armor and body equipment worn by an actor.
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/mob-armor-equipment-packet/>
#[derive(PacketWrite, Debug)]
#[packet(32)]
pub struct CMobArmorEquipment {
    /// Runtime entity ID of the equipped actor.
    pub target_runtime_id: ActorRuntimeID,
    /// Item equipped in the head (helmet) slot.
    pub head: NetworkItemStackDescriptor,
    /// Item equipped in the chest (chestplate/elytra) slot.
    pub torso: NetworkItemStackDescriptor,
    /// Item equipped in the legs (leggings) slot.
    pub legs: NetworkItemStackDescriptor,
    /// Item equipped in the feet (boots) slot.
    pub feet: NetworkItemStackDescriptor,
    /// Item equipped in the body (horse/wolf armor) slot.
    pub body: NetworkItemStackDescriptor,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mob_armor_equipment_empty_encodes_five_empty_descriptors() {
        let packet = CMobArmorEquipment {
            target_runtime_id: ActorRuntimeID(7),
            head: NetworkItemStackDescriptor::default(),
            torso: NetworkItemStackDescriptor::default(),
            legs: NetworkItemStackDescriptor::default(),
            feet: NetworkItemStackDescriptor::default(),
            body: NetworkItemStackDescriptor::default(),
        };
        let mut buf = Vec::new();
        packet.write(&mut buf).unwrap();
        // target_runtime_id = 7 (0x07), followed by 5 empty 8-byte ItemStackWrapper descriptors
        let mut expected = vec![0x07];
        expected.extend_from_slice(&[0x00; 5 * 8]);
        assert_eq!(buf, expected);
    }
}
