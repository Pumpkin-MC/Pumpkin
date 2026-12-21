// Last verified for v2259

use crate::{bedrock::types::AbilityValueType, codec::var_int::VarInt, serial::PacketRead};
use pumpkin_macros::packet;

/// Sent by the client to request permission to modify a player ability (such as flying).
#[derive(PacketRead)]
#[packet(184)]
pub struct SRequestAbility {
    /// Identifier of the requested ability.
    pub ability: VarInt,
    pub value_type: AbilityValueType,
    pub bool_value: bool,
    pub float_value: f32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_ability_uses_v2168_packet_id_and_payload() {
        assert_eq!(<SRequestAbility as crate::Packet>::PACKET_ID, 184);

        let packet = SRequestAbility::read(&mut [2, 1, 1, 0, 0, 0, 0].as_slice()).unwrap();
        assert_eq!(packet.ability, VarInt(1));
        assert_eq!(packet.value_type, AbilityValueType::Bool);
        assert!(packet.bool_value);
    }
}
