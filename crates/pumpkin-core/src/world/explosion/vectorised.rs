//! Runtime CPU SIMD dispatch for hot explosion ray-marching and DDA kernels.
//!
//! Compiles each inner loop for baseline x86-64, AVX2 (+ BMI1/BMI2/POPCNT), and
//! AVX-512 (+ DQ/BW/VL/BMI1/BMI2/POPCNT) and picks the widest supported ISA once at runtime.
//! Because Rust does not contract separate multiply and add operations into FMA, every ISA
//! variant produces bit-identical IEEE-754 results.

#[cfg(target_arch = "x86_64")]
use std::sync::LazyLock;

/// Wide SIMD ISA tiers beyond baseline x86-64.
#[cfg(target_arch = "x86_64")]
#[derive(Clone, Copy)]
pub(super) enum Registers {
    Avx2,
    Avx512,
}

/// Widest supported SIMD tier on the current CPU, probed once.
#[cfg(target_arch = "x86_64")]
pub(super) static WIDEST: LazyLock<Option<Registers>> = LazyLock::new(|| {
    macro_rules! has {
        ($($feature:tt)*) => { $(std::arch::is_x86_feature_detected!($feature))&&* };
    }
    let has_avx2 = has!("avx2" "bmi1" "bmi2" "popcnt");
    let has_avx512 = has_avx2 && has!("avx512f" "avx512dq" "avx512bw" "avx512vl");
    match (has_avx512, has_avx2) {
        (true, _) => Some(Registers::Avx512),
        (_, true) => Some(Registers::Avx2),
        _ => None,
    }
});

/// Bit-exact `floor(x) as i32` that uses single-instruction hardware `vroundsd`/`vroundpd`
/// when `HW_FLOOR` is true (AVX2 / AVX-512) and inline branchless SSE2 otherwise.
#[inline]
pub(super) fn simd_floor_i32<const HW_FLOOR: bool>(x: f64) -> i32 {
    if HW_FLOOR {
        x.floor() as i32
    } else {
        let i = x as i32;
        i.saturating_sub(i32::from(x < f64::from(i)))
    }
}

/// Defines a function compiled for baseline, AVX2, and AVX-512 with runtime dispatch.
/// Inside the body, `HW_FLOOR: bool` is `true` for AVX2/AVX-512 (enabling hardware `vroundpd`)
/// and `false` for baseline SSE2 / non-x86_64.
macro_rules! vectorised {
    (
        $(#[$meta:meta])*
        $visibility:vis fn $name:ident $(<$($lt:lifetime),*>)? ($($argument:ident: $type:ty),* $(,)?) $(-> $result:ty)?
        $body:block
    ) => {
        $(#[$meta])*
        $visibility fn $name $(<$($lt),*>)? ($($argument: $type),*) $(-> $result)? {
            #[inline(always)]
            #[expect(
                clippy::too_many_lines,
                reason = "SIMD kernel body is monomorphized per target ISA inside one function"
            )]
            fn portable <$($($lt,)*)? const HW_FLOOR: bool> ($($argument: $type),*) $(-> $result)? $body
            #[cfg(target_arch = "x86_64")]
            {
                use crate::world::explosion::vectorised::{Registers, WIDEST};
                #[target_feature(enable = "avx2,bmi1,bmi2,popcnt")]
                fn with_avx2 $(<$($lt),*>)? ($($argument: $type),*) $(-> $result)? {
                    portable::<true>($($argument),*)
                }
                #[target_feature(enable = "avx512f,avx512dq,avx512bw,avx512vl,bmi1,bmi2,popcnt")]
                fn with_avx512 $(<$($lt),*>)? ($($argument: $type),*) $(-> $result)? {
                    portable::<true>($($argument),*)
                }
                match *WIDEST {
                    // SAFETY: `WIDEST` verified every enabled target feature on this CPU.
                    Some(Registers::Avx512) => return unsafe { with_avx512($($argument),*) },
                    // SAFETY: `WIDEST` verified every enabled target feature on this CPU.
                    Some(Registers::Avx2) => return unsafe { with_avx2($($argument),*) },
                    None => {}
                }
            }
            portable::<false>($($argument),*)
        }
    };
}
pub(super) use vectorised;
