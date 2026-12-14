use pumpkin_data::damage::DamageType;

use crate::entity::effects::{EffectSource, MobEffect, strength};
use crate::entity::living::LivingEntity;

/// Instant health heals, and instant damage hurts, `base << amplifier`.
const INSTANT_HEAL_BASE: i32 = 4;
const INSTANT_DAMAGE_BASE: i32 = 6;

pub struct HealOrHarmMobEffect {
    pub is_harm: bool,
}

impl HealOrHarmMobEffect {
    /// `scale` is `None` for an effect ticking on the entity, whose heal never goes negative.
    /// With a `source`, harm is indirect magic credited to it and its owner.
    fn apply(
        &self,
        living: &LivingEntity,
        amplifier: u8,
        scale: Option<f64>,
        source: Option<EffectSource<'_>>,
    ) {
        let scaled = |base: i32| {
            let doubled = strength::doubled(base, amplifier);
            scale.map_or(doubled, |scale| (scale * f64::from(doubled) + 0.5) as i32) as f32
        };
        if self.is_harm == living.is_inverted_heal_and_harm() {
            let amount = scaled(INSTANT_HEAL_BASE);
            living.heal(if scale.is_none() {
                amount.max(0.0)
            } else {
                amount
            });
        } else if let Some(dyn_self) = living
            .entity
            .world
            .load()
            .get_entity_by_id(living.entity.entity_id)
        {
            let (damage_type, direct, owner) = source
                .map_or((DamageType::MAGIC, None, None), |s| {
                    (DamageType::INDIRECT_MAGIC, Some(s.direct), s.owner)
                });
            dyn_self.damage_with_context(
                &*dyn_self,
                scaled(INSTANT_DAMAGE_BASE),
                damage_type,
                None,
                direct,
                owner,
            );
        }
    }
}

impl MobEffect for HealOrHarmMobEffect {
    fn should_apply_effect_tick(&self, duration: i32, _amplifier: u8) -> bool {
        duration >= 1
    }

    fn apply_effect_tick(&self, living: &LivingEntity, amplifier: u8) -> bool {
        self.apply(living, amplifier, None, None);
        true
    }

    fn apply_instantaneous_effect(
        &self,
        living: &LivingEntity,
        amplifier: u8,
        scale: f64,
        source: Option<EffectSource<'_>>,
    ) {
        self.apply(living, amplifier, Some(scale), source);
    }
}
