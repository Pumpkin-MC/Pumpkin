use crate::{bedrock::types::PackIdVersion, serial::PacketWrite};

/// Information describing a resource pack available on the server.
#[derive(PacketWrite)]
pub struct PackInfoData {
    /// UUID and version string identifying the pack.
    pub pack_id_version: PackIdVersion,
    /// Size of the pack in bytes.
    pub pack_size: u64,
    /// Encryption key for marketplace or encrypted content.
    pub content_key: String,
    /// Specific subpack folder name, if applicable.
    pub subpack_name: String,
    /// Content identity identifier.
    pub content_identity: String,
    /// True if the pack contains JavaScript or game test scripts.
    pub has_scripts: bool,
    /// True if the pack includes custom add-on behaviors.
    pub is_addon_pack: bool,
    /// True if the pack includes PBR textures for ray tracing (RTX).
    pub is_ray_tracing_capable: bool,
    /// Optional CDN URL where the client can download the pack.
    pub cdn_url: String,
}
