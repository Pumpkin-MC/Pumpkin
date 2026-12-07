use pumpkin_data::damage::DamageType;

use crate::entity::effect::MobEffect;
use crate::entity::living::LivingEntity;

pub struct PoisonMobEffect;

impl MobEffect for PoisonMobEffect {
    fn should_apply_effect_tick(&self, tick_count: i32, amplifier: u8) -> bool {
        // Java's `25 >> amplification` masks the shift to 5 bits, like `wrapping_shr`.
        let interval = 25i32.wrapping_shr(u32::from(amplifier));
        if interval > 0 {
            tick_count % interval == 0
        } else {
            true
        }
    }

    fn apply_effect_tick(&self, living: &LivingEntity, _amplifier: u8) -> bool {
        if living.health.load() > 1.0
            && let Some(dyn_self) = living
                .entity
                .world
                .load()
                .get_entity_by_id(living.entity.entity_id)
        {
            dyn_self.damage(&*dyn_self, 1.0, DamageType::MAGIC);
        }
        true
    }
}
