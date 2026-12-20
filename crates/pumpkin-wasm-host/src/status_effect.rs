use crate::pumpkin::plugin::status_effect;
use pumpkin_plugin_host::status_effect::{
    StatusEffectInstance as HostStatusEffectInstance, StatusEffectType as HostStatusEffectType,
};

#[must_use]
pub fn from_wasm_status_effect_type(
    t: status_effect::StatusEffectType,
) -> pumpkin_data::status_effect::EffectType {
    HostStatusEffectType::from(t).into()
}

#[must_use]
pub fn to_wasm_status_effect_instance(
    effect: &pumpkin_data::potion::Effect,
) -> Option<status_effect::StatusEffectInstance> {
    HostStatusEffectInstance::from_effect(effect).map(Into::into)
}
