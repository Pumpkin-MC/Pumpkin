// Last verified for v2259

use pumpkin_macros::packet;

use crate::{
    codec::var_uint::VarUInt,
    serial::{PacketRead, PacketWrite},
};

/// Synchronizes the player's selected hotbar slot.
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/player-hotbar-packet/>
#[derive(PacketRead, PacketWrite)]
#[packet(48)]
pub struct BPlayerHotbar {
    /// Zero-based slot index selected in the hotbar.
    pub selected_slot: VarUInt,
    /// Container identifier (usually player inventory).
    pub container_id: u8,
    /// Whether the receiver should select the slot immediately.
    pub should_select_slot: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selected_slot_precedes_container_and_selection_flag() {
        let bytes = [7, 0, 1];
        let packet = BPlayerHotbar::read(&mut bytes.as_slice()).unwrap();
        assert_eq!(packet.selected_slot.0, 7);
        assert_eq!(packet.container_id, 0);
        assert!(packet.should_select_slot);

        let mut encoded = Vec::new();
        packet.write(&mut encoded).unwrap();
        assert_eq!(encoded, bytes);
    }
}
