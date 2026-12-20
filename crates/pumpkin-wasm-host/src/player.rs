use crate::{
    pumpkin::plugin::{
        bedrock_packets::ClientboundPacket as WitBedrockPacket,
        java_packets::ClientboundPacket as WitJavaPacket,
        player::BedrockMinecraftVersion as WitBedrockMinecraftVersion,
    },
    state::PluginHostState,
};
use pumpkin_data::packet::CURRENT_MC_VERSION;
use pumpkin_plugin_host::player::{
    BedrockMinecraftVersion as HostBedrockMinecraftVersion, BedrockPacket, JavaPacket,
};
use pumpkin_util::version::BedrockMinecraftVersion as CoreBedrockMinecraftVersion;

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
