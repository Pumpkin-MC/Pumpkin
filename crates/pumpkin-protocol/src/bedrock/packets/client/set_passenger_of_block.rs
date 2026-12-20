// Last verified for v2259

use pumpkin_macros::packet;

use crate::{
    bedrock::types::{ActorUniqueID, PassengerOfBlockData},
    serial::PacketWrite,
};

/// Sent by the server to attach or detach an entity to/from a block.
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/set-passenger-of-block-packet/>
#[derive(Clone, Debug, PartialEq, PacketWrite)]
#[packet(357)]
pub struct CSetPassengerOfBlock {
    /// Unique entity ID of the passenger.
    pub passenger: ActorUniqueID,
    /// Block passenger data, or None to stop riding.
    pub passenger_of_block_data: Option<PassengerOfBlockData>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_none_passenger_of_block_as_false() {
        let packet = CSetPassengerOfBlock {
            passenger: ActorUniqueID(42),
            passenger_of_block_data: None,
        };
        let mut encoded = Vec::new();
        packet.write(&mut encoded).expect("write packet");
        // VarLong(42) zigzag is 84, followed by false (0)
        assert_eq!(encoded, [84, 0]);
    }
}
