use pumpkin_data::potion::Effect;

use crate::generated::names::{from_wit_status_effect, to_wit_status_effect};
use crate::pumpkin::plugin::status_effect::{Host, StatusEffectInstance};
use crate::state::PluginHostState;

impl Host for PluginHostState {}

/// The duration of an effect that never ends. Plugins see it as `u32::MAX`.
const INFINITE: i32 = -1;

#[must_use]
pub fn to_wit_status_effect_instance(effect: &Effect) -> StatusEffectInstance {
    let duration = match effect.duration {
        INFINITE => u32::MAX,
        ticks => ticks.max(0).cast_unsigned(),
    };
    StatusEffectInstance {
        effect_type: to_wit_status_effect(effect.effect_type),
        duration,
        amplifier: effect.amplifier,
        ambient: effect.ambient,
        show_particles: effect.show_particles,
        show_icon: effect.show_icon,
    }
}

#[must_use]
pub fn from_wit_status_effect_instance(effect: StatusEffectInstance) -> Effect {
    let duration = match effect.duration {
        u32::MAX => INFINITE,
        ticks => ticks.try_into().unwrap_or(i32::MAX),
    };
    Effect {
        effect_type: from_wit_status_effect(effect.effect_type),
        duration,
        amplifier: effect.amplifier,
        ambient: effect.ambient,
        show_particles: effect.show_particles,
        show_icon: effect.show_icon,
        blend: false,
    }
}
