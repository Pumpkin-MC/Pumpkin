// Last verified for v2259

use crate::{
    bedrock::types::{Experiments, PackInstanceId, editor_pack_type::EditorPackType},
    serial::PacketWrite,
};
use pumpkin_macros::packet;

/// Sent by the server to define the order in which resource and behavior packs are applied by the client.
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/resource-pack-stack-packet/>
#[derive(PacketWrite)]
#[packet(7)]
pub struct CResourcePackStackPacket {
    /// If true, textures from the resource packs are strictly required to join.
    pub texture_pack_required: bool,
    /// Ordered list of packs to apply in bottom-to-top priority.
    #[serial(max_items = 65535)]
    pub texture_pack_list: Vec<PackInstanceId>,
    /// Base vanilla version of the game.
    pub base_game_version: String,
    /// Experimental gameplay feature toggles enabled for this world.
    pub experiments: Experiments,
    /// Bitmask of built-in editor packs to add to the stack.
    pub editor_pack_types: EditorPackType,
}
