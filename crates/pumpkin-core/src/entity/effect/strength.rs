//! How an effect grows with its amplifier, shared by every effect.

use std::ops::{Add, Mul};

/// Amplifier 0 is level 1. An `i32`, so amplifier 255 cannot overflow.
#[must_use]
pub const fn level(amplifier: u8) -> i32 {
    amplifier as i32 + 1
}

/// `base` once per level, e.g. 4 absorption per level.
#[must_use]
pub fn per_level<T>(base: T, amplifier: u8) -> T
where
    T: From<u8> + Add<Output = T> + Mul<Output = T>,
{
    base * (T::from(amplifier) + T::from(1))
}

/// `base` raised to the level, e.g. mining fatigue's `0.3^level`.
#[must_use]
pub fn per_level_pow(base: f64, amplifier: u8) -> f64 {
    base.powi(level(amplifier))
}

/// `base` doubled per amplifier, e.g. instant health's `4 << amplifier`.
/// Java masks the shift to 5 bits, so high amplifiers wrap instead of overflowing.
#[must_use]
pub const fn doubled(base: i32, amplifier: u8) -> i32 {
    base.wrapping_shl(amplifier as u32)
}

/// Whether a ticking effect acts on `tick`: every `base >> amplifier` ticks, every tick once
/// that reaches 0. Java masks the shift to 5 bits, like `wrapping_shr`.
#[must_use]
pub const fn acts_every(base: i32, amplifier: u8, tick: i32) -> bool {
    let interval = base.wrapping_shr(amplifier as u32);
    interval <= 0 || tick % interval == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strength_follows_the_vanilla_formulas() {
        assert_eq!(level(255), 256);
        assert_eq!(per_level(4.0f32, 1), 8.0);
        assert_eq!(per_level(5, 3), 20);
        assert_eq!(doubled(6, 2), 24);
        // Java: `4 << 32` is `4 << 0`.
        assert_eq!(doubled(4, 32), 4);
        assert!((per_level_pow(0.3, 2) - 0.027).abs() < 1e-12);
        // Regeneration I heals every 50 ticks, II every 25.
        assert!(acts_every(50, 0, 100) && !acts_every(50, 0, 125));
        assert!(acts_every(50, 1, 125));
        // Poison V: 25 >> 4 = 1, so every tick.
        assert!(acts_every(25, 4, 7));
        // Wither at amplifier 6: 40 >> 6 = 0, so every tick.
        assert!(acts_every(40, 6, 3));
    }
}
