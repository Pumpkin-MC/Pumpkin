use crate::entity::effects::MobEffect;
use crate::entity::living::LivingEntity;

pub struct SaturationMobEffect;

impl SaturationMobEffect {
    /// Vanilla passes `1.0` to `FoodData.eat`.
    const SATURATION_MODIFIER: f32 = 1.0;
}

/// Vanilla `FoodConstants.saturationByModifier`.
fn saturation_by_modifier(nutrition: u8, modifier: f32) -> f32 {
    f32::from(nutrition) * modifier * 2.0
}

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
                .add_saturation(saturation_by_modifier(hunger, Self::SATURATION_MODIFIER));
        }
        true
    }
}
