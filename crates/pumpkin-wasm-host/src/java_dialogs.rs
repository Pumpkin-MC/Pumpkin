use crate::pumpkin::plugin::java_dialogs::Host;
use crate::state::PluginHostState;

#[pumpkin_macros::owner_access]
impl Host for PluginHostState {}
