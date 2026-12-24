use crate::pumpkin::plugin::status_effect;
use crate::pumpkin::plugin::status_effect::StatusEffectType;
use crate::state::PluginHostState;
use pumpkin_data::effect::StatusEffect;

impl status_effect::Host for PluginHostState {}

// TODO: the plugin API has no `breath_of_the_nautilus` and no `freezing`, so plugins never see them.
macro_rules! status_effects {
    ($($wasm:ident => $effect:ident,)*) => {
        #[must_use]
        pub const fn from_wasm_status_effect_type(t: StatusEffectType) -> &'static StatusEffect {
            match t {
                $(StatusEffectType::$wasm => &StatusEffect::$effect,)*
            }
        }

        #[must_use]
        pub fn to_wasm_status_effect_type(effect: &StatusEffect) -> Option<StatusEffectType> {
            $(if *effect == StatusEffect::$effect {
                return Some(StatusEffectType::$wasm);
            })*
            None
        }
    };
}

status_effects! {
    Speed => SPEED,
    Slowness => SLOWNESS,
    Haste => HASTE,
    MiningFatigue => MINING_FATIGUE,
    Strength => STRENGTH,
    InstantHealth => INSTANT_HEALTH,
    InstantDamage => INSTANT_DAMAGE,
    JumpBoost => JUMP_BOOST,
    Nausea => NAUSEA,
    Regeneration => REGENERATION,
    Resistance => RESISTANCE,
    FireResistance => FIRE_RESISTANCE,
    WaterBreathing => WATER_BREATHING,
    Invisibility => INVISIBILITY,
    Blindness => BLINDNESS,
    NightVision => NIGHT_VISION,
    Hunger => HUNGER,
    Weakness => WEAKNESS,
    Poison => POISON,
    Wither => WITHER,
    HealthBoost => HEALTH_BOOST,
    Absorption => ABSORPTION,
    Saturation => SATURATION,
    Glowing => GLOWING,
    Levitation => LEVITATION,
    Luck => LUCK,
    Unluck => UNLUCK,
    SlowFalling => SLOW_FALLING,
    ConduitPower => CONDUIT_POWER,
    DolphinsGrace => DOLPHINS_GRACE,
    BadOmen => BAD_OMEN,
    HeroOfTheVillage => HERO_OF_THE_VILLAGE,
    Darkness => DARKNESS,
    TrialOmen => TRIAL_OMEN,
    RaidOmen => RAID_OMEN,
    WindCharged => WIND_CHARGED,
    Weaving => WEAVING,
    Oozing => OOZING,
    Infested => INFESTED,
}

#[must_use]
pub fn to_wasm_status_effect_instance(
    effect: &pumpkin_data::potion::Effect,
) -> Option<status_effect::StatusEffectInstance> {
    Some(status_effect::StatusEffectInstance {
        effect_type: to_wasm_status_effect_type(effect.effect_type)?,
        duration: u32::try_from(effect.duration).unwrap_or(0),
        amplifier: effect.amplifier,
        ambient: effect.ambient,
        show_particles: effect.show_particles,
        show_icon: effect.show_icon,
    })
}
