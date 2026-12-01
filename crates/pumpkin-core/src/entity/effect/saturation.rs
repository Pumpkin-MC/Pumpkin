use crate::entity::effect::MobEffect;
use crate::entity::living::LivingEntity;

pub struct SaturationMobEffect;

impl MobEffect for SaturationMobEffect {
    fn should_apply_effect_tick(&self, duration: i32, _amplifier: u8) -> bool {
        duration >= 1
    }

    fn apply_effect_tick(&self, living: &LivingEntity, amplifier: u8) -> bool {
        let world = living.entity.world.load();
        if let Some(entity) = world.get_entity_by_id(living.entity.entity_id)
            && let Some(player) = entity.get_player()
        {
            let hunger = amplifier.saturating_add(1);
            player.hunger_manager.add_hunger(hunger);
            player
                .hunger_manager
                .add_saturation(f32::from(hunger) * 2.0);
        }
        true
    }
}
