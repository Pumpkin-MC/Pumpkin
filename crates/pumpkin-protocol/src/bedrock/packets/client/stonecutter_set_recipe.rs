// Last verified for v2259

use pumpkin_macros::packet;

use crate::{bedrock::types::ActorUniqueID, codec::var_int::VarInt, serial::PacketWrite};

/// Sent by the server to synchronize the selected stonecutter recipe index to the client.
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/clientbound-stonecutter-set-recipe-packet/>
#[derive(Clone, Debug, PartialEq, Eq, PacketWrite)]
#[packet(355)]
pub struct CStonecutterSetRecipe {
    /// Entity unique ID of the player owning the container.
    pub player_id: ActorUniqueID,
    /// Container ID of the stonecutter.
    pub container_id: u8,
    /// Selected recipe index.
    pub recipe_index: VarInt,
}
