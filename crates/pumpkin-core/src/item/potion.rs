use crate::entity::effects::{EffectSource, INFINITE_DURATION, ends_within};
use crate::entity::living::LivingEntity;
use crate::plugin::api::events::entity::{EffectCause, EffectPotionCause};
use pumpkin_data::data_component_impl::{PotionContentsImpl, PotionDurationScaleImpl};
use pumpkin_data::effect::StatusEffect;
use pumpkin_data::item_stack::ItemStack;

/// (`StatusEffect`, duration, amplifier, ambient, `show_particles`, `show_icon`)
pub type PotionEffectEntry = (&'static StatusEffect, i32, u8, bool, bool, bool);

/// Utilities for reading potion contents from an `ItemStack` and applying effects.
pub struct PotionContents;

/// Vanilla `PotionContents.BASE_POTION_COLOR`, as RGB.
pub const BASE_POTION_COLOR: i32 = 0x0038_5dc6;
/// Splash effects ending within this many ticks are dropped.
const SPLASH_MIN_DURATION: i32 = 20;
/// Instant effects from an area effect cloud hit at half strength.
const AREA_EFFECT_CLOUD_INSTANT_SCALE: f64 = 0.5;

/// Source context for applying potion effects (affects scaling rules).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PotionApplicationSource {
    Drink,
    Splash,
    AreaEffectCloud,
    Arrow,
}

/// Vanilla `MobEffectInstance.mapDuration`: infinite and zero durations stay as they are.
fn map_duration(duration: i32, mapper: impl FnOnce(i32) -> i32) -> i32 {
    if duration == INFINITE_DURATION || duration == 0 {
        duration
    } else {
        mapper(duration)
    }
}

/// Vanilla `MobEffectInstance.withScaledDuration`.
#[must_use]
pub fn scaled_duration(duration: i32, duration_scale: f32) -> i32 {
    map_duration(duration, |d| {
        ((d as f32 * duration_scale).floor() as i32).max(1)
    })
}

/// Vanilla `ThrownSplashPotion.onHitAsPotion`: `None` when the effect would end within a second.
#[must_use]
pub fn splash_duration(duration: i32, distance_scale: f64, duration_scale: f32) -> Option<i32> {
    let duration = map_duration(duration, |d| {
        (distance_scale * f64::from(d) * f64::from(duration_scale) + 0.5) as i32
    });
    (!ends_within(duration, SPLASH_MIN_DURATION)).then_some(duration)
}

/// Instant health and instant damage.
#[must_use]
pub fn is_instant(effect: &StatusEffect) -> bool {
    effect == &StatusEffect::INSTANT_DAMAGE || effect == &StatusEffect::INSTANT_HEALTH
}

impl PotionApplicationSource {
    /// `distance_scale` only matters for splashes.
    const fn instant_scale(self, distance_scale: f64) -> Option<f64> {
        match self {
            Self::AreaEffectCloud => Some(AREA_EFFECT_CLOUD_INSTANT_SCALE),
            Self::Arrow => None,
            Self::Drink => Some(1.0),
            Self::Splash => Some(distance_scale),
        }
    }

    /// `None` drops the effect.
    fn duration(self, duration: i32, distance_scale: f64, duration_scale: f32) -> Option<i32> {
        match self {
            Self::Splash => splash_duration(duration, distance_scale, duration_scale),
            Self::AreaEffectCloud | Self::Arrow | Self::Drink => {
                Some(scaled_duration(duration, duration_scale))
            }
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
    pub fn read_potion_effects(stack: &ItemStack) -> Vec<PotionEffectEntry> {
        // Prefer generated potion id if present, otherwise use custom_effects
        if let Some(pc) = stack.get_data_component::<PotionContentsImpl>() {
            let mut out = Self::base_potion_effects(pc.potion_id);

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

    /// The effects of a base potion id, listed before the custom ones as in `forEachEffect`.
    #[must_use]
    pub fn base_potion_effects(potion_id: Option<i32>) -> Vec<PotionEffectEntry> {
        potion_id
            .and_then(|id| u8::try_from(id).ok())
            .and_then(pumpkin_data::potion::Potion::from_id)
            .map(|potion| {
                potion
                    .effects
                    .iter()
                    .map(|e| {
                        (
                            e.effect_type,
                            e.duration,
                            e.amplifier,
                            e.ambient,
                            e.show_particles,
                            e.show_icon,
                        )
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The stack's `POTION_DURATION_SCALE`, 1 when absent.
    #[must_use]
    pub fn duration_scale(stack: &ItemStack) -> f32 {
        stack
            .get_data_component::<PotionDurationScaleImpl>()
            .map_or(1.0, |component| component.scale)
    }

    /// Vanilla `PotionContents.getColor` as RGB: the custom color, else the visible effects
    /// weighted by level.
    #[must_use]
    pub fn color(stack: &ItemStack, effects: &[PotionEffectEntry]) -> i32 {
        if let Some(color) = stack
            .get_data_component::<PotionContentsImpl>()
            .and_then(|contents| contents.custom_color)
        {
            return color & 0x00FF_FFFF;
        }
        let (mut red, mut green, mut blue, mut weight) = (0, 0, 0, 0);
        for &(effect, _, amplifier, _, show_particles, _) in effects {
            if show_particles {
                let level = i32::from(amplifier) + 1;
                red += level * ((effect.color >> 16) & 0xFF);
                green += level * ((effect.color >> 8) & 0xFF);
                blue += level * (effect.color & 0xFF);
                weight += level;
            }
        }
        if weight == 0 {
            BASE_POTION_COLOR
        } else {
            ((red / weight) << 16) | ((green / weight) << 8) | (blue / weight)
        }
    }

    /// Vanilla `Potion.hasInstantEffects`: only the base potion counts.
    #[must_use]
    pub fn has_instant_effects(stack: &ItemStack) -> bool {
        stack
            .get_data_component::<PotionContentsImpl>()
            .and_then(|contents| contents.potion_id)
            .and_then(|id| u8::try_from(id).ok())
            .and_then(pumpkin_data::potion::Potion::from_id)
            .is_some_and(|potion| potion.effects.iter().any(|e| is_instant(e.effect_type)))
    }

    /// Applies drunk, cloud or arrow effects, with durations scaled by `duration_scale`.
    pub fn apply_effects_to(
        target: &LivingEntity,
        effects: Vec<PotionEffectEntry>,
        duration_scale: f32,
        source: PotionApplicationSource,
        effect_source: Option<EffectSource<'_>>,
        entity_source: Option<&dyn crate::entity::EntityBase>,
    ) {
        Self::apply_scaled(
            target,
            effects,
            1.0,
            duration_scale,
            source,
            effect_source,
            entity_source,
        );
    }

    /// Applies splash effects, weakened by `distance_scale`.
    pub fn apply_splash_effects_to(
        target: &LivingEntity,
        effects: Vec<PotionEffectEntry>,
        distance_scale: f64,
        duration_scale: f32,
        effect_source: Option<EffectSource<'_>>,
        entity_source: Option<&dyn crate::entity::EntityBase>,
    ) {
        Self::apply_scaled(
            target,
            effects,
            distance_scale,
            duration_scale,
            PotionApplicationSource::Splash,
            effect_source,
            entity_source,
        );
    }

    fn apply_scaled(
        target: &LivingEntity,
        effects: Vec<PotionEffectEntry>,
        distance_scale: f64,
        duration_scale: f32,
        source: PotionApplicationSource,
        effect_source: Option<EffectSource<'_>>,
        entity_source: Option<&dyn crate::entity::EntityBase>,
    ) {
        for (effect_type, duration, amplifier, ambient, show_particles, show_icon) in effects {
            // Instant effects apply once; arrows add them as 1-tick effects instead, like
            // vanilla `Arrow.doPostHurtEffects`.
            if let Some(scale) = source.instant_scale(distance_scale)
                && target.apply_instant_effect(
                    effect_type,
                    amplifier,
                    scale,
                    effect_source,
                    source.cause(),
                )
            {
                continue;
            }
            let Some(duration) = source.duration(duration, distance_scale, duration_scale) else {
                continue;
            };
            let effect = pumpkin_data::potion::Effect {
                effect_type,
                duration,
                amplifier,
                ambient,
                show_particles,
                // A splash rebuilds the effect, so the icon follows the particles.
                show_icon: if source == PotionApplicationSource::Splash {
                    show_particles
                } else {
                    show_icon
                },
                blend: false,
            };
            target.add_effect_with_source(effect, entity_source, source.cause());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{PotionApplicationSource, PotionContents, scaled_duration, splash_duration};
    use pumpkin_data::data_component_impl::PotionContentsImpl;
    use pumpkin_data::effect::StatusEffect;
    use pumpkin_data::item::Item;
    use pumpkin_data::item_stack::ItemStack;
    use pumpkin_data::potion::Potion;

    #[test]
    fn tipped_arrow_scale_shortens_duration_without_reducing_instant_potency() {
        let scale = PotionContents::duration_scale(&ItemStack::new(1, &Item::TIPPED_ARROW));

        assert_eq!(scale, 0.125);
        assert_eq!(
            PotionApplicationSource::Arrow.duration(160, 1.0, scale),
            Some(20)
        );
        assert_eq!(PotionApplicationSource::Arrow.instant_scale(1.0), None);
    }

    #[test]
    fn lingering_and_drunk_potions_read_their_duration_scale() {
        let lingering = PotionContents::duration_scale(&ItemStack::new(1, &Item::LINGERING_POTION));
        assert_eq!(lingering, 0.25);
        assert_eq!(
            PotionContents::duration_scale(&ItemStack::new(1, &Item::POTION)),
            1.0
        );
        // A 3:00 potion lingers for 45 seconds.
        assert_eq!(scaled_duration(3600, lingering), 900);
        assert_eq!(scaled_duration(1, lingering), 1);
        assert_eq!(scaled_duration(-1, lingering), -1);
        assert_eq!(scaled_duration(0, lingering), 0);
    }

    #[test]
    fn splash_duration_rounds_and_drops_short_effects() {
        // 0.75 * 45 = 33.75 rounds up, where flooring would give 33.
        assert_eq!(splash_duration(45, 0.75, 1.0), Some(34));
        assert_eq!(splash_duration(3600, 0.5, 1.0), Some(1800));
        assert_eq!(splash_duration(3600, 0.5, 0.25), Some(450));
        // 20 ticks or less never lands.
        assert_eq!(splash_duration(40, 0.5, 1.0), None);
        assert_eq!(splash_duration(41, 0.5, 1.0), Some(21));
        assert_eq!(splash_duration(100, 0.0, 1.0), None);
        assert_eq!(splash_duration(-1, 0.1, 1.0), Some(-1));
    }

    #[test]
    fn color_weights_visible_effects_by_level() {
        let stack = ItemStack::new(1, &Item::POTION);
        let red = &StatusEffect::INSTANT_DAMAGE;
        let effects = [
            (red, 1, 1, false, true, true),
            (&StatusEffect::SPEED, 100, 0, false, false, true),
        ];
        assert_eq!(
            PotionContents::color(&stack, &effects),
            red.color & 0x00FF_FFFF
        );
        assert_eq!(PotionContents::color(&stack, &[]), super::BASE_POTION_COLOR);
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
