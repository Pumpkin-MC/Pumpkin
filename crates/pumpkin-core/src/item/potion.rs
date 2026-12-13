use crate::entity::living::{EffectSource, LivingEntity};
use crate::plugin::api::events::entity::{EffectCause, EffectPotionCause};
use pumpkin_data::effect::StatusEffect;
use pumpkin_data::item_stack::ItemStack;

/// Utilities for reading potion contents from an `ItemStack` and applying effects.
pub struct PotionContents;

/// Source context for applying potion effects (affects scaling rules).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PotionApplicationSource {
    Drink,
    Splash,
    /// `AreaEffectCloud` application (shorter durations and weaker instant potency)
    AreaEffectCloud,
    Arrow,
}

impl PotionApplicationSource {
    const fn instant_scale(self, scale: f32) -> Option<f32> {
        match self {
            Self::AreaEffectCloud => Some(scale * 0.5),
            Self::Arrow => None,
            Self::Drink | Self::Splash => Some(scale),
        }
    }

    const fn duration_scale(self, scale: f32) -> f32 {
        match self {
            Self::AreaEffectCloud => scale * 0.25,
            Self::Arrow | Self::Drink | Self::Splash => scale,
        }
    }

    const fn cause(self) -> EffectCause {
        match self {
            Self::Drink => EffectCause::Potion(EffectPotionCause::Drink),
            Self::Splash => EffectCause::Potion(EffectPotionCause::Splash),
            Self::AreaEffectCloud => EffectCause::Potion(EffectPotionCause::AreaEffectCloud),
            Self::Arrow => EffectCause::Potion(EffectPotionCause::Arrow),
        }
    }
}

impl PotionContents {
    /// Read effects from an `ItemStack`'s `PotionContents` data component.
    #[must_use]
    pub fn read_potion_effects(
        stack: &ItemStack,
    ) -> Vec<(&'static StatusEffect, i32, u8, bool, bool, bool)> {
        // Prefer generated potion id if present, otherwise use custom_effects
        if let Some(pc) =
            stack.get_data_component::<pumpkin_data::data_component_impl::PotionContentsImpl>()
        {
            // Custom effects present
            let mut out = Vec::new();
            if let Some(potion) = pc
                .potion_id
                .and_then(|id| u8::try_from(id).ok())
                .and_then(pumpkin_data::potion::Potion::from_id)
            {
                for e in potion.effects {
                    out.push((
                        e.effect_type,
                        e.duration,
                        e.amplifier,
                        e.ambient,
                        e.show_particles,
                        e.show_icon,
                    ));
                }
            }

            // Custom effects appended
            for ce in &pc.custom_effects {
                if let Some(se) = StatusEffect::from_minecraft_name(&ce.effect_id) {
                    out.push((
                        se,
                        ce.duration,
                        ce.amplifier as u8,
                        ce.ambient,
                        ce.show_particles,
                        ce.show_icon,
                    ));
                }
            }

            return out;
        }

        Vec::new()
    }

    /// Apply instant or duration effects to a target living entity.
    pub fn apply_effects_to(
        target: &LivingEntity,
        effects: Vec<(&'static StatusEffect, i32, u8, bool, bool, bool)>,
        scale: f32,
        source: PotionApplicationSource,
        effect_source: Option<EffectSource<'_>>,
        entity_source: Option<&dyn crate::entity::EntityBase>,
    ) {
        for (effect_type, duration, amplifier, ambient, show_particles, show_icon) in effects {
            // Like vanilla, instant effects are applied once and never added to the active
            // effects, where they would linger.
            if !target.apply_instant_effect(
                effect_type,
                amplifier,
                source.instant_scale(scale).map(f64::from),
                effect_source,
            ) {
                // Duration scaling
                let duration_scale = source.duration_scale(scale);

                // TODO: compare against `living::INFINITE_DURATION` instead of -1.
                let dur = if duration == -1 {
                    -1
                } else {
                    ((duration as f32) * duration_scale).max(1.0) as i32
                };
                let eff = pumpkin_data::potion::Effect {
                    effect_type,
                    duration: dur,
                    amplifier,
                    ambient,
                    show_particles,
                    show_icon,
                    blend: false,
                };
                target.add_effect_with_source(eff, entity_source, source.cause());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{PotionApplicationSource, PotionContents};
    use pumpkin_data::data_component_impl::{PotionContentsImpl, PotionDurationScaleImpl};
    use pumpkin_data::effect::StatusEffect;
    use pumpkin_data::item::Item;
    use pumpkin_data::item_stack::ItemStack;
    use pumpkin_data::potion::Potion;

    #[test]
    fn tipped_arrow_scale_shortens_duration_without_reducing_instant_potency() {
        let tipped_arrow = ItemStack::new(1, &Item::TIPPED_ARROW);
        let scale = tipped_arrow
            .get_data_component::<PotionDurationScaleImpl>()
            .expect("tipped arrows should define a potion duration scale")
            .scale;

        assert_eq!(PotionApplicationSource::Arrow.duration_scale(scale), 0.125);
        assert_eq!(
            (160.0 * PotionApplicationSource::Arrow.duration_scale(scale)) as i32,
            20
        );
        assert_eq!(PotionApplicationSource::Arrow.instant_scale(scale), None);
    }

    #[test]
    fn freezing_potion_resolves_its_effect() {
        let mut stack = ItemStack::new(1, &Item::POTION);
        stack.set_data_component(PotionContentsImpl {
            potion_id: Some(i32::from(Potion::FREEZING.id)),
            custom_color: None,
            custom_effects: Vec::new(),
            custom_name: None,
        });

        let effects = PotionContents::read_potion_effects(&stack);
        assert_eq!(effects.len(), 1);
        assert_eq!(effects[0].0, &StatusEffect::FREEZING);
        assert_eq!(effects[0].1, 900);
    }
}
