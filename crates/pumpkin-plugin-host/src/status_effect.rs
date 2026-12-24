use pumpkin_data::status_effect::EffectType;
use pumpkin_macros::api;

pub const API_SINCE: &str = "0.1.0";

#[api(mirror = "EffectType")]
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
        let name = effect
            .effect_type
            .minecraft_name
            .strip_prefix("minecraft:")
            .unwrap_or(effect.effect_type.minecraft_name);
        let effect_type = EffectType::from_name(name)
            .ok_or("unknown effect type")?
            .into();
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
