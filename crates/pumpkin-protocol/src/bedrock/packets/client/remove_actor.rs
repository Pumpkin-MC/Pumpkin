// Last verified for v2259

use crate::{bedrock::types::ActorUniqueID, serial::PacketWrite};
use pumpkin_macros::packet;

/// Sent by the server to despawn an entity from the client's world.
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/remove-actor-packet/>
#[derive(PacketWrite)]
#[packet(14)]
pub struct CRemoveActor {
    /// Unique entity ID of the entity to remove.
    pub target_actor_id: ActorUniqueID,
}

impl CRemoveActor {
    #[must_use]
    pub const fn new(target_actor_id: ActorUniqueID) -> Self {
        Self { target_actor_id }
    }
}
