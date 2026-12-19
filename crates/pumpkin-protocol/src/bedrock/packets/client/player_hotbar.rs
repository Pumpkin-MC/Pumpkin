// Last verified for v2259

use pumpkin_macros::packet;

use crate::{codec::var_uint::VarUInt, serial::PacketWrite};

/// Sent by the server to update the active selected hotbar slot of the player.
///
/// https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/player-hotbar-packet/
#[derive(PacketWrite)]
#[packet(48)]
pub struct CPlayerHotbar {
    /// Zero-based slot index selected in the hotbar.
    pub selected_slot: VarUInt,
    /// Container identifier (usually player inventory).
    pub container_id: u8,
    /// Whether the client should immediately focus the slot.
    pub should_select_slot: bool,
}
