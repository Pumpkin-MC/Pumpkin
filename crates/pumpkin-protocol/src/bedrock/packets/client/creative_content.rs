// Last verified for v2259

use pumpkin_macros::packet;

use crate::{
    bedrock::types::{CreativeGroupInfoPayload, CreativeItemEntryPayload},
    serial::PacketWrite,
};

/// Sent by the server to populate the creative inventory menu with item categories, groups, and items.
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/creative-content-packet/>
#[derive(PacketWrite)]
#[packet(145)]
pub struct CCreativeContent<'a> {
    /// Creative tab groups with category icons and display names.
    pub groups: &'a [CreativeGroupInfoPayload],
    /// Individual creative item stack entries.
    pub entries: &'a [CreativeItemEntryPayload],
}
