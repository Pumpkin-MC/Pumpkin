use pumpkin_data::effect::StatusEffect;
use pumpkin_macros::api;

pub const API_SINCE: &str = "0.1.0";

#[api]
#[derive(Clone, Copy)]
pub enum StatusEffectType {
    Speed,
    Slowness,
    Haste,
    MiningFatigue,
    Strength,
    InstantHealth,
    InstantDamage,
    JumpBoost,
    Nausea,
    Regeneration,
    Resistance,
    FireResistance,
    WaterBreathing,
    Invisibility,
    Blindness,
    NightVision,
    Hunger,
    Weakness,
    Poison,
    Wither,
    HealthBoost,
    Absorption,
    Saturation,
    Glowing,
    Levitation,
    Luck,
    Unluck,
    SlowFalling,
    ConduitPower,
    DolphinsGrace,
    BadOmen,
    HeroOfTheVillage,
    Darkness,
    TrialOmen,
    RaidOmen,
    WindCharged,
    Weaving,
    Oozing,
    Infested,
}

macro_rules! status_effects {
    ($($name:ident => $effect:ident,)*) => {
        impl StatusEffectType {
            #[must_use]
            pub const fn effect(self) -> &'static StatusEffect {
                match self {
                    $(Self::$name => &StatusEffect::$effect,)*
                }
            }

            // TODO: the plugin API lacks `breath_of_the_nautilus` and `freezing`.
            fn from_effect(effect: &StatusEffect) -> Option<Self> {
                $(if *effect == StatusEffect::$effect {
                    return Some(Self::$name);
                })*
                None
            }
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

#[api]
#[derive(Clone, Copy)]
pub struct StatusEffectInstance {
    pub effect_type: StatusEffectType,
    pub duration: u32,
    pub amplifier: u8,
    pub ambient: bool,
    pub show_particles: bool,
    pub show_icon: bool,
}

impl TryFrom<&pumpkin_data::potion::Effect> for StatusEffectInstance {
    type Error = &'static str;

    fn try_from(effect: &pumpkin_data::potion::Effect) -> Result<Self, Self::Error> {
        let effect_type =
            StatusEffectType::from_effect(effect.effect_type).ok_or("unknown effect type")?;
        Ok(Self {
            effect_type,
            duration: u32::try_from(effect.duration).unwrap_or(0),
            amplifier: effect.amplifier,
            ambient: effect.ambient,
            show_particles: effect.show_particles,
            show_icon: effect.show_icon,
        })
    }
}
