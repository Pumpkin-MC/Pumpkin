// Last verified for v2259

use crate::{
    bedrock::types::{PackIdVersion, PackInfoData},
    serial::PacketWrite,
};
use pumpkin_macros::packet;

/// Sent by the server to list all resource and behavior packs required or available to download.
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/resource-packs-info-packet/>
#[derive(PacketWrite)]
#[packet(6)]
pub struct CResourcePacksInfo {
    /// If true, the client must accept and download all packs to join.
    pub resource_pack_required: bool,
    /// Whether any packs in the list are add-on packs.
    pub has_addon_packs: bool,
    /// Whether any packs contain client-side scripting.
    pub has_scripts: bool,
    /// Whether vibrant visual shader enhancements should be disabled.
    pub force_disable_vibrant_visuals: bool,
    /// World template UUID and version, if joining a world template.
    pub world_template_id_and_version: PackIdVersion,
    /// Array of resource packs available on the server.
    #[serial(max_items = 65535)]
    pub resource_packs: Vec<PackInfoData>,
}
