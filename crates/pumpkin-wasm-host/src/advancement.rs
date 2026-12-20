use crate::pumpkin::plugin::advancement::AdvancementInfo as WitAdvancementInfo;
use crate::state::PluginHostState;
use pumpkin_data::Advancement;
pub use pumpkin_plugin_host::advancement::find_advancement;

pub fn to_wasm_advancement_info(
    state: &mut PluginHostState,
    advancement: &'static Advancement,
) -> wasmtime::Result<WitAdvancementInfo> {
    WitAdvancementInfo::from_host(state, advancement.into())
}
