// Last verified for v2259

use pumpkin_macros::packet;

use crate::{bedrock::types::ActorLink, serial::PacketWrite};

/// Sent by the server to create, modify, or remove an attachment link between two entities (e.g. riding).
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/set-actor-link-packet/>
#[derive(PacketWrite)]
#[packet(41)]
pub struct CSetActorLink {
    /// Attachment link descriptor defining the vehicle and passenger entities.
    pub link: ActorLink,
}
