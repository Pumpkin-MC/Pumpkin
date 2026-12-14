use crate::entity::effects::{MobEffect, strength};
use crate::entity::living::LivingEntity;

const ABSORPTION_PER_LEVEL: f32 = 4.0;

pub struct AbsorptionMobEffect;

impl MobEffect for AbsorptionMobEffect {
    fn should_apply_effect_tick(&self, _duration: i32, _amplifier: u8) -> bool {
        true
    }

    fn apply_effect_tick(&self, living: &LivingEntity, _amplifier: u8) -> bool {
        living.get_absorption() > 0.0
    }

    fn on_effect_started(&self, living: &LivingEntity, amplifier: u8) {
        let granted = strength::per_level(ABSORPTION_PER_LEVEL, amplifier);
        living.set_absorption(
            living
                .absorption
                .load()
                .max(granted)
                .min(living.get_max_absorption()),
        );
    }
}
