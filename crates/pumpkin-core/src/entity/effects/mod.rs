//! Status effects and their behaviour, like `attributes` for attributes.

pub mod absorption;
pub mod bad_omen;
pub mod freezing;
pub mod heal_or_harm;
pub mod hunger;
pub mod infested;
pub mod living;
mod nbt;
pub mod oozing;
pub mod poison;
pub mod raid_omen;
pub mod regeneration;
pub mod saturation;
pub mod strength;
mod sync;
pub mod weaving;
pub mod wind_charged;
pub mod wither;

pub use living::{EffectSource, INFINITE_DURATION};
pub(crate) use living::{RefusesEffects, ends_within};
pub(crate) use nbt::{read_hidden_effects, write_hidden_effects};
pub use sync::{bedrock_effect_id, bedrock_remove_effect_packet, effect_update_packets};

use pumpkin_data::damage::DamageType;
use pumpkin_data::effect::StatusEffect;
use pumpkin_data::potion::Effect;
use pumpkin_util::GameMode;
use pumpkin_util::math::vector3::Vector3;
use std::sync::Arc;

use crate::entity::EntityBase;
use crate::entity::living::LivingEntity;
use crate::entity::player::Player;
use crate::plugin::api::events::entity::EffectCause;
use crate::world::World;

pub trait MobEffect: Send + Sync {
    /// Returns true if `apply_effect_tick` should be called for the current tick and duration.
    fn should_apply_effect_tick(&self, _duration: i32, _amplifier: u8) -> bool {
        false
    }

    /// Applies periodic/tick-based effect logic on a living entity. Returning false ends the effect.
    fn apply_effect_tick(&self, _living: &LivingEntity, _amplifier: u8) -> bool {
        true
    }

    /// Applies an instant effect from a potion or cloud once, at `scale`; by default one tick.
    fn apply_instantaneous_effect(
        &self,
        living: &LivingEntity,
        amplifier: u8,
        _scale: f64,
        _source: Option<EffectSource<'_>>,
    ) {
        self.apply_effect_tick(living, amplifier);
    }

    /// Runs on every add the entity accepts, also when the active effect stays as it was.
    fn on_effect_started(&self, _living: &LivingEntity, _amplifier: u8) {}

    /// Called when an entity carrying this effect is hurt.
    fn on_mob_hurt(
        &self,
        _living: &LivingEntity,
        _amplifier: u8,
        _damage_type: &DamageType,
        _damage_amount: f32,
    ) {
    }

    /// Vanilla `onMobRemoved` with `KILLED`: the entity is removed after dying.
    fn on_mob_removed(&self, _living: &LivingEntity, _amplifier: u8) {}
}

pub static ABSORPTION: absorption::AbsorptionMobEffect = absorption::AbsorptionMobEffect;
pub static INSTANT_HEALTH: heal_or_harm::HealOrHarmMobEffect =
    heal_or_harm::HealOrHarmMobEffect { is_harm: false };
pub static INSTANT_DAMAGE: heal_or_harm::HealOrHarmMobEffect =
    heal_or_harm::HealOrHarmMobEffect { is_harm: true };
pub static REGENERATION: regeneration::RegenerationMobEffect = regeneration::RegenerationMobEffect;
pub static POISON: poison::PoisonMobEffect = poison::PoisonMobEffect;
pub static WITHER: wither::WitherMobEffect = wither::WitherMobEffect;
pub static FREEZING: freezing::FreezingMobEffect = freezing::FreezingMobEffect;
pub static HUNGER: hunger::HungerMobEffect = hunger::HungerMobEffect;
pub static SATURATION: saturation::SaturationMobEffect = saturation::SaturationMobEffect;
pub static BAD_OMEN: bad_omen::BadOmenMobEffect = bad_omen::BadOmenMobEffect;
pub static RAID_OMEN: raid_omen::RaidOmenMobEffect = raid_omen::RaidOmenMobEffect;
pub static INFESTED: infested::InfestedMobEffect = infested::InfestedMobEffect;
pub static OOZING: oozing::OozingMobEffect = oozing::OozingMobEffect;
pub static WEAVING: weaving::WeavingMobEffect = weaving::WeavingMobEffect;
pub static WIND_CHARGED: wind_charged::WindChargedMobEffect = wind_charged::WindChargedMobEffect;

/// Effects with behaviour beyond their attribute modifiers.
static MOB_EFFECTS: &[(&StatusEffect, &dyn MobEffect)] = &[
    (&StatusEffect::ABSORPTION, &ABSORPTION),
    (&StatusEffect::INSTANT_HEALTH, &INSTANT_HEALTH),
    (&StatusEffect::INSTANT_DAMAGE, &INSTANT_DAMAGE),
    (&StatusEffect::REGENERATION, &REGENERATION),
    (&StatusEffect::POISON, &POISON),
    (&StatusEffect::WITHER, &WITHER),
    (&StatusEffect::FREEZING, &FREEZING),
    (&StatusEffect::HUNGER, &HUNGER),
    (&StatusEffect::SATURATION, &SATURATION),
    (&StatusEffect::BAD_OMEN, &BAD_OMEN),
    (&StatusEffect::RAID_OMEN, &RAID_OMEN),
    (&StatusEffect::INFESTED, &INFESTED),
    (&StatusEffect::OOZING, &OOZING),
    (&StatusEffect::WEAVING, &WEAVING),
    (&StatusEffect::WIND_CHARGED, &WIND_CHARGED),
];

/// `MOB_EFFECTS` by effect id, built at compile time: every effect ticks through this, so
/// it is an index instead of a search comparing whole `StatusEffect`s.
static MOB_EFFECTS_BY_ID: [Option<&dyn MobEffect>; StatusEffect::ALL.len()] = {
    let mut table: [Option<&dyn MobEffect>; StatusEffect::ALL.len()] =
        [None; StatusEffect::ALL.len()];
    let mut i = 0;
    while i < MOB_EFFECTS.len() {
        let (effect_type, mob_effect) = MOB_EFFECTS[i];
        table[effect_type.id as usize] = Some(mob_effect);
        i += 1;
    }
    table
};

#[must_use]
pub fn get_mob_effect(effect: &'static StatusEffect) -> Option<&'static dyn MobEffect> {
    MOB_EFFECTS_BY_ID
        .get(usize::from(effect.id))
        .copied()
        .flatten()
}

/// Gives `effect` to survival and adventure players within `radius` that are not allied to
/// `source` and either lack it, have a weaker one, or have one ending within `display_limit`.
pub fn add_effect_to_players_around(
    world: &World,
    source: Option<&dyn EntityBase>,
    position: Vector3<f64>,
    radius: f64,
    effect: &Effect,
    display_limit: i32,
    cause: EffectCause,
) -> Vec<Arc<Player>> {
    let players: Vec<_> = world
        .get_nearby_players(position, radius)
        .into_iter()
        .filter(|player| {
            matches!(
                player.gamemode.load(),
                GameMode::Survival | GameMode::Adventure
            ) && source.is_none_or(|source| !source.is_allied_to(player.as_ref()))
                && player
                    .get_entity()
                    .pos
                    .load()
                    .squared_distance_to_vec(&position)
                    < radius * radius
                && player.get_effect(effect.effect_type).is_none_or(|current| {
                    current.amplifier < effect.amplifier
                        || ends_within(current.duration, display_limit - 1)
                })
        })
        .collect();
    for player in &players {
        player
            .living_entity
            .add_effect_with_source(effect.clone(), source, cause);
    }
    players
}

#[cfg(test)]
mod tests {
    use super::MobEffect;
    use super::{
        poison::PoisonMobEffect, regeneration::RegenerationMobEffect, wither::WitherMobEffect,
    };
    use pumpkin_data::effect::StatusEffect;
    #[test]
    fn mob_effects_are_found_by_id() {
        for &(effect_type, mob_effect) in super::MOB_EFFECTS {
            let found = super::get_mob_effect(effect_type).expect(effect_type.minecraft_name);
            assert!(
                std::ptr::addr_eq(found, mob_effect),
                "{}",
                effect_type.minecraft_name
            );
        }
        assert!(super::get_mob_effect(&StatusEffect::SPEED).is_none());
    }

    #[test]
    fn periodic_effect_intervals_follow_java_int_shift() {
        // Regeneration `50 >> amp`: 3 at amp 4, 1 at amp 5, 0 (every tick) at amp 6,
        // and Java masks the shift, so amp 32 is back to 50.
        let regeneration = RegenerationMobEffect;
        assert!(regeneration.should_apply_effect_tick(50, 0));
        assert!(!regeneration.should_apply_effect_tick(49, 0));
        assert!(!regeneration.should_apply_effect_tick(4, 4));
        assert!(regeneration.should_apply_effect_tick(4, 5));
        assert!(regeneration.should_apply_effect_tick(7, 6));
        assert!(!regeneration.should_apply_effect_tick(49, 32));
        assert!(regeneration.should_apply_effect_tick(0, 0));

        // Wither `40 >> amp`: 2 at amp 4, 1 at amp 5.
        let wither = WitherMobEffect;
        assert!(!wither.should_apply_effect_tick(3, 4));
        assert!(wither.should_apply_effect_tick(3, 5));

        // Poison `25 >> amp`: 1 at amp 4, 0 at amp 5, 25 again at amp 32.
        let poison = PoisonMobEffect;
        assert!(poison.should_apply_effect_tick(3, 5));
        assert!(!poison.should_apply_effect_tick(24, 32));
    }
}
