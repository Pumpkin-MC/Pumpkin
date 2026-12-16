use crate::entity::effects::{MobEffect, strength};
use crate::entity::living::LivingEntity;

/// Ticks between heals at level I.
const HEAL_INTERVAL: i32 = 50;

pub struct RegenerationMobEffect;

impl MobEffect for RegenerationMobEffect {
    fn should_apply_effect_tick(&self, tick_count: i32, amplifier: u8) -> bool {
        strength::acts_every(HEAL_INTERVAL, amplifier, tick_count)
    }

    fn apply_effect_tick(&self, living: &LivingEntity, _amplifier: u8) -> bool {
        let current_health = living.health.load();
        let max_health = living.get_max_health();
        if current_health < max_health && current_health > 0.0 {
            living.heal(1.0);
        }
        true
    }
}
