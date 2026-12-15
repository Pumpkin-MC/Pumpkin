use pumpkin_macros::packet;
use pumpkin_util::math::{position::BlockPos, vector3::Vector3};
use uuid::Uuid;

use crate::{codec::var_long::VarLong, serial::PacketWrite};

/// Sent by the server to attach or detach an entity to/from a block.
#[derive(Clone, Debug, PartialEq, PacketWrite)]
#[packet(335)]
pub struct CSetPassengerOfBlock {
    /// Unique entity ID of the passenger.
    pub passenger_unique_id: VarLong,
    /// Block passenger data, or None to stop riding.
    pub passenger_of_block: Option<PassengerOfBlockData>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_none_passenger_of_block_as_false() {
        let packet = CSetPassengerOfBlock {
            passenger_unique_id: VarLong(42),
            passenger_of_block: None,
        };
        let mut encoded = Vec::new();
        packet.write(&mut encoded).expect("write packet");
        // VarLong(42) zigzag is 84, followed by false (0)
        assert_eq!(encoded, [84, 0]);
    }
}
