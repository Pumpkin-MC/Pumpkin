//! Vanilla 1.21.1's `Mth` arithmetic, by its overloads: floats and doubles cross as their bits.

use std::sync::OnceLock;

/// The bits of 2^44, which leave a fraction's first eight binary digits in the low word.
const FRACTION_BIAS: u64 = 4_805_340_802_404_319_232;

/// `Math.min`: NaN wins, and `-0.0` is below `0.0`.
fn min(a: f32, b: f32) -> f32 {
    if a.is_nan() || b.is_nan() { f32::NAN } else if a == b { if a.is_sign_negative() { a } else { b } } else { a.min(b) }
}

fn clamp(value: f32, low: f32, high: f32) -> f32 {
    if value < low { low } else { min(value, high) }
}

fn wrap(degrees: f32) -> f32 {
    let mut value = degrees % 360.0;
    if value >= 180.0 {
        value -= 360.0;
    }
    if value < -180.0 {
        value += 360.0;
    }
    value
}

fn approach(from: f32, to: f32, step: f32) -> f32 {
    let step = step.abs();
    if from < to { clamp(from + step, from, to) } else { clamp(from - step, to, from) }
}

/// Vanilla's `atan2`, from its table of 257 arcsines.
fn atan2(mut y: f64, mut x: f64) -> f64 {
    static TABLE: OnceLock<Vec<(f64, f64)>> = OnceLock::new();
    let table = TABLE.get_or_init(|| {
        (0..257)
            .map(|step| {
                let angle = (f64::from(step) / 256.0).asin();
                (angle, angle.cos())
            })
            .collect()
    });
    let square = x * x + y * y;
    if square.is_nan() {
        return f64::NAN;
    }
    let (below, left) = (y < 0.0, x < 0.0);
    y = if below { -y } else { y };
    x = if left { -x } else { x };
    let steep = y > x;
    if steep {
        std::mem::swap(&mut x, &mut y);
    }
    let guess = f64::from_bits((6_910_469_410_427_058_090 - (square.to_bits() as i64 >> 1)) as u64);
    let inverse = guess * (1.5 - 0.5 * square * guess * guess);
    x *= inverse;
    y *= inverse;
    let biased = f64::from_bits(FRACTION_BIAS) + y;
    // Java's `(int)` of the bits: the table's index. Zero or infinite lengths leave the table.
    let Some(&(arcsine, cosine)) = table.get(biased.to_bits() as u32 as usize) else {
        return f64::NAN;
    };
    let rest = y * cosine - x * (biased - f64::from_bits(FRACTION_BIAS));
    let mut angle = arcsine + (6.0 + rest * rest) * rest * 0.166_666_666_666_666_66;
    if steep {
        angle = std::f64::consts::FRAC_PI_2 - angle;
    }
    if left {
        angle = std::f64::consts::PI - angle;
    }
    if below { -angle } else { angle }
}

/// The answer to a pure `Mth` method, or `None` for one served elsewhere.
pub(super) fn serve(name: &str, descriptor: &str, arguments: &[i64]) -> Option<i64> {
    let f = |at: usize| f32::from_bits(arguments[at] as u32);
    let d = |at: usize| f64::from_bits(arguments[at] as u64);
    let float = |value: f32| Some(i64::from(value.to_bits()));
    let double = |value: f64| Some(value.to_bits() as i64);
    match (name, descriptor) {
        ("clamp", "(FFF)F") => float(clamp(f(0), f(1), f(2))),
        ("clamp", "(DDD)D") => {
            let (value, low, high) = (d(0), d(1), d(2));
            double(if value < low { low } else if value.is_nan() || high.is_nan() { f64::NAN } else { value.min(high) })
        }
        ("lerp", "(FFF)F") => float(f(1) + f(0) * (f(2) - f(1))),
        ("lerp", "(DDD)D") => double(d(1) + d(0) * (d(2) - d(1))),
        ("rotLerp", "(FFF)F") => float(f(1) + f(0) * wrap(f(2) - f(1))),
        ("degreesDifference", "(FF)F") => float(wrap(f(1) - f(0))),
        ("approachDegrees", "(FFF)F") => float(approach(f(0), f(0) + wrap(f(1) - f(0)), f(2))),
        ("atan2", "(DD)D") => double(atan2(d(0), d(1))),
        ("positiveCeilDiv", "(II)I") => {
            let (value, by) = (arguments[0] as i32, arguments[1] as i32);
            // `-Math.floorDiv(-value, by)`; Java throws on zero.
            let (value, by) = (i64::from(value.wrapping_neg()), i64::from(by));
            (by != 0).then(|| {
                let floor = value / by - i64::from(value % by != 0 && (value < 0) != (by < 0));
                i64::from((floor as i32).wrapping_neg())
            })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_vanilla() {
        let f = |value: f32| i64::from(value.to_bits());
        let d = |value: f64| value.to_bits() as i64;
        assert_eq!(serve("clamp", "(FFF)F", &[f(3.0), f(0.0), f(1.0)]), Some(f(1.0)));
        assert_eq!(serve("lerp", "(DDD)D", &[d(0.25), d(2.0), d(4.0)]), Some(d(2.5)));
        assert_eq!(serve("rotLerp", "(FFF)F", &[f(0.5), f(170.0), f(-170.0)]), Some(f(180.0)));
        assert_eq!(serve("approachDegrees", "(FFF)F", &[f(170.0), f(-170.0), f(5.0)]), Some(f(175.0)));
        assert_eq!(serve("positiveCeilDiv", "(II)I", &[7, 2]), Some(4));
        assert_eq!(serve("positiveCeilDiv", "(II)I", &[-7, 2]), Some(-3));
        for (y, x) in [(1.0, 1.0), (-2.0, 0.5), (0.3, -4.0), (-1.0, -1.0), (0.0, 1.0)] {
            assert!((atan2(y, x) - f64::atan2(y, x)).abs() < 1e-6, "{y} {x}");
        }
    }
}
