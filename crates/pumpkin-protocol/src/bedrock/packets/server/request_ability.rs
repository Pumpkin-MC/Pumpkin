use crate::{bedrock::types::AbilityValue, codec::var_int::VarInt, serial::PacketRead};
use pumpkin_macros::packet;
use std::io::{Error, Read};

/// Sent by the client to request permission to modify a player ability (such as flying).
#[derive(PacketRead)]
#[packet(184)]
pub struct SRequestAbility {
    /// Identifier of the requested ability.
    pub ability: VarInt,
    /// Requested ability state or value.
    pub value: AbilityValue,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_ability_uses_v2168_packet_id_and_payload() {
        assert_eq!(<SRequestAbility as crate::Packet>::PACKET_ID, 184);

        let packet = SRequestAbility::read(&mut [2, 1, 1, 0, 0, 0, 0].as_slice()).unwrap();
        assert_eq!(packet.ability, VarInt(1));
        assert!(matches!(packet.value, AbilityValue::Bool(true)));
    }
}
