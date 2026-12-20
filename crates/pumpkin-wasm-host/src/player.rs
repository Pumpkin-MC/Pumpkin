use crate::{
    pumpkin::plugin::{
        bedrock_packets::ClientboundPacket as WitBedrockPacket,
        java_packets::ClientboundPacket as WitJavaPacket,
        permission::PermissionLevel as WitPermissionLevel,
        player::{
            BedrockMinecraftVersion as WitBedrockMinecraftVersion, ServerLink as WitServerLink,
        },
    },
    state::PluginHostState,
};
use pumpkin_data::packet::CURRENT_MC_VERSION;
use pumpkin_plugin_host::{
    permission::PermissionLevel as HostPermissionLevel,
    player::{BedrockMinecraftVersion as HostBedrockMinecraftVersion, BedrockPacket, JavaPacket},
};
use pumpkin_util::{
    permission::PermissionLvl, version::BedrockMinecraftVersion as CoreBedrockMinecraftVersion,
};

// Needed by event_types::BedrockMinecraftVersion because the v0.2 WIT keeps `v-1-26-30`.
impl From<CoreBedrockMinecraftVersion> for WitBedrockMinecraftVersion {
    fn from(value: CoreBedrockMinecraftVersion) -> Self {
        HostBedrockMinecraftVersion::from(value).into()
    }
}

impl WitJavaPacket {
    #[expect(
        clippy::unnecessary_wraps,
        reason = "Mapped adapter signature required by generated api_host.rs"
    )]
    pub(crate) fn into_host(self, _state: &mut PluginHostState) -> wasmtime::Result<JavaPacket> {
        Ok(crate::generated_packets::serialize_java_packet(
            &self,
            CURRENT_MC_VERSION,
        ))
    }
}

impl WitBedrockPacket {
    #[expect(
        clippy::unnecessary_wraps,
        reason = "Mapped adapter signature required by generated api_host.rs"
    )]
    pub(crate) fn into_host(self, _state: &mut PluginHostState) -> wasmtime::Result<BedrockPacket> {
        Ok(crate::generated_packets::serialize_bedrock_packet(&self))
    }
}

// Temporary bridges for `crate::server` until `server` is wired to `pumpkin-plugin-host`.
pub(crate) fn from_wit_server_link(
    state: &mut PluginHostState,
    link: WitServerLink,
) -> wasmtime::Result<(pumpkin_protocol::Label, String)> {
    Ok(link.into_host(state)?.into_protocol_parts())
}

pub(crate) fn to_wit_permission_level(level: PermissionLvl) -> WitPermissionLevel {
    HostPermissionLevel::from(level).into()
}

pub(crate) fn from_wit_permission_level(level: WitPermissionLevel) -> PermissionLvl {
    HostPermissionLevel::from(level).into()
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "Matches legacy server.rs callers"
)]
pub(crate) fn parse_ban_expiry(
    expires_at_utc: Option<String>,
    duration_seconds: Option<u64>,
) -> Option<time::OffsetDateTime> {
    pumpkin_plugin_host::player::parse_ban_expiry(expires_at_utc.as_deref(), duration_seconds)
}
