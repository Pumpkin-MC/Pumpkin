use crate::plugin::api::events::entity::entity_potion_effect::EffectCause;
use pumpkin_data::effect::StatusEffect;

use crate::entity::effects::MobEffect;
use crate::entity::living::LivingEntity;

pub struct HealOrHarmMobEffect {
    pub effect_type: &'static StatusEffect,
}

impl MobEffect for HealOrHarmMobEffect {
    fn should_apply_effect_tick(&self, duration: i32, _amplifier: u8) -> bool {
        duration >= 1
    }

    fn apply_effect_tick(&self, living: &LivingEntity, amplifier: u8) -> bool {
        // Heal and harm fire no effect event, so the cause is never read.
        living.apply_instant_effect(
            self.effect_type,
            amplifier,
            None,
            None,
            EffectCause::Unknown,
        );
        true
    }
}
