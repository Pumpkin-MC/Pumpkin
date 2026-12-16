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
    fn shifts_wrap_like_java_and_zero_intervals_act_every_tick() {
        // Java masks shifts to 5 bits: `4 << 32` is `4 << 0`, `50 >> 32` is `50 >> 0`.
        assert_eq!(doubled(4, 32), 4);
        assert!(!acts_every(50, 32, 49));
        // Wither at amplifier 6: `40 >> 6` is 0, so every tick.
        assert!(acts_every(40, 6, 3));
    }
}
