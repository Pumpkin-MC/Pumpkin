/* This file is generated. Do not edit manually. */
use crate::effect::StatusEffect;
pub struct SuspiciousEffect {
    pub effect: &'static StatusEffect,
    pub duration: i32,
}
#[must_use]
pub const fn get_suspicious_effects(item_id: u16) -> Option<&'static [SuspiciousEffect]> {
    match item_id {
        316 => Some(&[SuspiciousEffect {
            effect: &StatusEffect::FIRE_RESISTANCE,
            duration: 60i32,
        }]),
        317 => Some(&[SuspiciousEffect {
            effect: &StatusEffect::BLINDNESS,
            duration: 220i32,
        }]),
        315 => Some(&[SuspiciousEffect {
            effect: &StatusEffect::SATURATION,
            duration: 7i32,
        }]),
        313 => Some(&[SuspiciousEffect {
            effect: &StatusEffect::NAUSEA,
            duration: 140i32,
        }]),
        323 => Some(&[SuspiciousEffect {
            effect: &StatusEffect::JUMP_BOOST,
            duration: 100i32,
        }]),
        310 => Some(&[SuspiciousEffect {
            effect: &StatusEffect::SATURATION,
            duration: 7i32,
        }]),
        311 => Some(&[SuspiciousEffect {
            effect: &StatusEffect::SATURATION,
            duration: 7i32,
        }]),
        324 => Some(&[SuspiciousEffect {
            effect: &StatusEffect::POISON,
            duration: 220i32,
        }]),
        312 => Some(&[SuspiciousEffect {
            effect: &StatusEffect::BLINDNESS,
            duration: 220i32,
        }]),
        319 => Some(&[SuspiciousEffect {
            effect: &StatusEffect::WEAKNESS,
            duration: 140i32,
        }]),
        322 => Some(&[SuspiciousEffect {
            effect: &StatusEffect::REGENERATION,
            duration: 140i32,
        }]),
        321 => Some(&[SuspiciousEffect {
            effect: &StatusEffect::WEAKNESS,
            duration: 140i32,
        }]),
        314 => Some(&[SuspiciousEffect {
            effect: &StatusEffect::NIGHT_VISION,
            duration: 100i32,
        }]),
        318 => Some(&[SuspiciousEffect {
            effect: &StatusEffect::WEAKNESS,
            duration: 140i32,
        }]),
        326 => Some(&[SuspiciousEffect {
            effect: &StatusEffect::NIGHT_VISION,
            duration: 100i32,
        }]),
        320 => Some(&[SuspiciousEffect {
            effect: &StatusEffect::WEAKNESS,
            duration: 140i32,
        }]),
        325 => Some(&[SuspiciousEffect {
            effect: &StatusEffect::WITHER,
            duration: 140i32,
        }]),
        _ => None,
    }
}
