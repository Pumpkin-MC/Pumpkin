//! Internal `f64` math dispatch supporting both `std` and `no_std` (`libm`).

#[cfg(all(not(feature = "std"), not(feature = "libm")))]
compile_error!("pumpkin-worldgen-math requires either the `std` or `libm` feature");

#[cfg(all(feature = "std", feature = "libm"))]
use libm as _;

#[inline]
pub fn sqrt(x: f64) -> f64 {
    #[cfg(feature = "std")]
    {
        x.sqrt()
    }
    #[cfg(all(not(feature = "std"), feature = "libm"))]
    {
        libm::sqrt(x)
    }
}

#[inline]
#[cfg_attr(
    feature = "std",
    expect(
        clippy::missing_const_for_fn,
        reason = "the libm fallback is not const"
    )
)]
pub fn floor(x: f64) -> f64 {
    #[cfg(feature = "std")]
    {
        x.floor()
    }
    #[cfg(all(not(feature = "std"), feature = "libm"))]
    {
        libm::floor(x)
    }
}

#[inline]
pub fn hypot(x: f64, y: f64) -> f64 {
    let ax = x.abs();
    let ay = y.abs();
    if ax.is_infinite() {
        return ax;
    }
    if ay.is_infinite() {
        return ay;
    }
    if ax.is_nan() || ay.is_nan() {
        return ax + ay;
    }
    let (big, small) = if ax > ay { (ax, ay) } else { (ay, ax) };
    if big == 0.0 {
        return 0.0;
    }
    let r = small / big;
    big * sqrt(1.0 + r * r)
}

#[inline]
pub fn exp(x: f64) -> f64 {
    #[cfg(feature = "std")]
    {
        x.exp()
    }
    #[cfg(all(not(feature = "std"), feature = "libm"))]
    {
        libm::exp(x)
    }
}

#[inline]
pub fn expm1(x: f64) -> f64 {
    #[cfg(feature = "std")]
    {
        x.exp_m1()
    }
    #[cfg(all(not(feature = "std"), feature = "libm"))]
    {
        libm::expm1(x)
    }
}

#[inline]
pub fn ln(x: f64) -> f64 {
    #[cfg(feature = "std")]
    {
        x.ln()
    }
    #[cfg(all(not(feature = "std"), feature = "libm"))]
    {
        libm::log(x)
    }
}

#[inline]
pub const fn pow2i(exp: i32) -> f64 {
    match exp {
        ..=-1075 => 0.0,
        -1074..=-1023 => f64::from_bits(1 << (exp + 1074)),
        -1022..=1023 => f64::from_bits(((exp + 1023).cast_unsigned() as u64) << 52),
        _ => f64::INFINITY,
    }
}

/// Multiply by an integer power of two, retaining subnormals until the final rounding.
pub fn scale_pow2(mut x: f64, mut exp: i32) -> f64 {
    if exp > 1023 {
        x *= pow2i(1023);
        exp -= 1023;
        if exp > 1023 {
            x *= pow2i(1023);
            exp = (exp - 1023).min(1023);
        }
    } else if exp < -1022 {
        // 53 guard bits keep the intermediate normal whenever the result can be nonzero.
        x *= pow2i(-969);
        exp += 969;
        if exp < -1022 {
            x *= pow2i(-969);
            exp = (exp + 969).max(-1022);
        }
    }
    x * pow2i(exp)
}
