use crate::entity::effect::MobEffect;
use crate::entity::living::LivingEntity;

pub struct RegenerationMobEffect;

impl MobEffect for RegenerationMobEffect {
    fn should_apply_effect_tick(&self, tick_count: i32, amplifier: u8) -> bool {
        // Java's `50 >> amplification` masks the shift to 5 bits, like `wrapping_shr`.
        let interval = 50i32.wrapping_shr(u32::from(amplifier));
        if interval > 0 {
            tick_count % interval == 0
        } else {
            true
        }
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
