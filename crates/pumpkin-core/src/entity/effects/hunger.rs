use crate::entity::effects::{MobEffect, strength};
use crate::entity::living::LivingEntity;

/// Exhaustion added every tick at level I.
const EXHAUSTION_PER_TICK: f32 = 0.005;

pub struct HungerMobEffect;

impl MobEffect for HungerMobEffect {
    fn should_apply_effect_tick(&self, _duration: i32, _amplifier: u8) -> bool {
        true
    }

    fn apply_effect_tick(&self, living: &LivingEntity, amplifier: u8) -> bool {
        let world = living.entity.world.load();
        if let Some(entity) = world.get_entity_by_id(living.entity.entity_id)
            && let Some(player) = entity.get_player()
        {
            let exhaustion = strength::per_level(EXHAUSTION_PER_TICK, amplifier);
            player.add_exhaustion(exhaustion);
        }
        true
    }
}
