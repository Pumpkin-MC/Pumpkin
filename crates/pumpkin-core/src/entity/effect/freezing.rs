use pumpkin_data::sound::Sound;

use crate::entity::effect::MobEffect;
use crate::entity::living::LivingEntity;

pub struct FreezingMobEffect;

impl FreezingMobEffect {
    pub const TICKS_ADDED: i32 = 1;
    pub const DAMAGE_VALUE: f32 = 1.5;
}

impl MobEffect for FreezingMobEffect {
    fn should_apply_effect_tick(&self, _duration: i32, _amplifier: u8) -> bool {
        true
    }

    fn apply_effect_tick(&self, living: &LivingEntity, _amplifier: u8) -> bool {
        let dyn_self = living
            .entity
            .world
            .load()
            .get_entity_by_id(living.entity.entity_id);
        if let Some(dyn_self) = dyn_self {
            living
                .entity
                .freeze_for_ticks(dyn_self.as_ref(), Self::TICKS_ADDED);
        }
        true
    }

    fn on_effect_added(&self, living: &LivingEntity, _amplifier: u8) {
        if living.entity.is_silent() {
            return;
        }
        let world = living.entity.world.load();
        if let Some(dyn_self) = world.get_entity_by_id(living.entity.entity_id) {
            world.play_sound_fine(
                Sound::EventMobEffectFreezing,
                dyn_self.sound_source(),
                &living.entity.pos.load(),
                1.0,
                1.0,
            );
        }
    }
}
