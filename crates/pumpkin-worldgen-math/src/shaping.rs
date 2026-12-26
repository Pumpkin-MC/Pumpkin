//! Shaping functions, sigma stretching, and 1D spline curves for terrain profiles.

use alloc::vec;
use alloc::vec::Vec;

use crate::float;

/// Linear interpolation between `a` and `b`.
#[inline]
#[must_use]
pub fn lerp(a: f64, b: f64, t: f64) -> f64 {
    if t == 0.0 {
        return a;
    }
    if t == 1.0 {
        return b;
    }
    if (a < 0.0 && b > 0.0) || (a > 0.0 && b < 0.0) {
        return t * b + (1.0 - t) * a;
    }
    a + t * (b - a)
}

#[inline]
fn inverse_lerp(a: f64, b: f64, x: f64) -> f64 {
    let span = b - a;
    let offset = x - a;
    if (span.is_infinite() || offset.is_infinite())
        && a.is_finite()
        && b.is_finite()
        && x.is_finite()
    {
        (0.5 * x - 0.5 * a) / (0.5 * b - 0.5 * a)
    } else {
        offset / span
    }
}

/// Cubic Hermite smoothstep in `[0.0, 1.0]`.
#[inline]
#[must_use]
pub fn smoothstep(edge0: f64, edge1: f64, x: f64) -> f64 {
    if edge1 == edge0 {
        return if x.is_nan() {
            f64::NAN
        } else if x < edge0 {
            0.0
        } else {
            1.0
        };
    }
    let t = inverse_lerp(edge0, edge1, x).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Quintic Ken Perlin smootherstep in `[0.0, 1.0]` with zero first and second derivatives at edges.
#[inline]
#[must_use]
pub fn smootherstep(edge0: f64, edge1: f64, x: f64) -> f64 {
    if edge1 == edge0 {
        return if x.is_nan() {
            f64::NAN
        } else if x < edge0 {
            0.0
        } else {
            1.0
        };
    }
    let t = inverse_lerp(edge0, edge1, x).clamp(0.0, 1.0);
    (t * t * t * (t * (t * 6.0 - 15.0) + 10.0)).clamp(0.0, 1.0)
}

/// Maps `x` linearly from `[in_min, in_max]` to `[out_min, out_max]`.
#[inline]
#[must_use]
pub fn remap(x: f64, in_min: f64, in_max: f64, out_min: f64, out_max: f64) -> f64 {
    if in_max == in_min {
        return if x.is_nan() { f64::NAN } else { out_min };
    }
    let t = inverse_lerp(in_min, in_max, x);
    lerp(out_min, out_max, t)
}

/// Maps `x` linearly from `[in_min, in_max]` to `[out_min, out_max]`, clamping `t` to `[0.0, 1.0]`.
#[inline]
#[must_use]
pub fn remap_clamped(x: f64, in_min: f64, in_max: f64, out_min: f64, out_max: f64) -> f64 {
    if in_max == in_min {
        return if x.is_nan() { f64::NAN } else { out_min };
    }
    let t = inverse_lerp(in_min, in_max, x).clamp(0.0, 1.0);
    lerp(out_min, out_max, t)
}

/// Logistic sigmoid in `[0.0, 1.0]` centered at `0.0`.
#[inline]
#[must_use]
pub fn sigmoid(x: f64, steepness: f64) -> f64 {
    let v = steepness * x;
    let e = float::exp(-v.abs());
    if v < 0.0 {
        e / (1.0 + e)
    } else {
        1.0 / (1.0 + e)
    }
}

/// Normalized logistic stretch mapping `[0.0, 1.0]` around `center` with steepness `sigma`.
#[inline]
#[must_use]
pub fn logistic_stretch(x: f64, center: f64, sigma: f64) -> f64 {
    let x = x.clamp(0.0, 1.0);
    let k = sigma.abs();
    if k <= f64::EPSILON || x == 0.0 || x == 1.0 {
        return x;
    }
    if k.is_infinite() && x == center {
        return 0.5;
    }
    // Factor the endpoint differences before either sigmoid can round to 0 or 1.
    let rise = float::expm1(-k * x) / float::expm1(-k);
    let ratio = if center > x {
        let e = float::exp(k * (x - center));
        (e + float::exp(k * (x - 1.0))) / (1.0 + e)
    } else {
        (1.0 + float::exp(k * (center - 1.0))) / (1.0 + float::exp(k * (center - x)))
    };
    (rise * ratio).clamp(0.0, 1.0)
}

/// Schlick bias function pushing `[0.0, 1.0]` values toward `0.0` (`b < 0.5`) or `1.0` (`b > 0.5`).
#[inline]
#[must_use]
pub fn bias(x: f64, b: f64) -> f64 {
    let x = x.clamp(0.0, 1.0);
    let b = b.clamp(1e-6, 1.0 - 1e-6);
    x / (((1.0 / b) - 2.0) * (1.0 - x) + 1.0)
}

/// Schlick gain function sharpening (`g > 0.5`) or flattening (`g < 0.5`) `[0.0, 1.0]` around
/// `0.5`.
#[inline]
#[must_use]
pub fn gain(x: f64, g: f64) -> f64 {
    let x = x.clamp(0.0, 1.0);
    if x < 0.5 {
        0.5 * bias(2.0 * x, 1.0 - g)
    } else {
        1.0 - 0.5 * bias(2.0 - 2.0 * x, 1.0 - g)
    }
}

fn prepare_knots<T>(points: &mut Vec<T>, x: impl Fn(&T) -> f64) {
    points.retain(|p| x(p).is_finite());
    points.sort_by(|a, b| {
        x(a).partial_cmp(&x(b))
            .unwrap_or(core::cmp::Ordering::Equal)
    });
    points.dedup_by(|later, earlier| {
        if x(later) == x(earlier) {
            core::mem::swap(later, earlier);
            true
        } else {
            false
        }
    });
}

/// Piecewise linear lookup curve sorted by `x`.
#[derive(Debug, Clone)]
pub struct PiecewiseLinear {
    points: Vec<(f64, f64)>,
}

impl PiecewiseLinear {
    /// Ignores nonfinite X coordinates and keeps the last point at each repeated X.
    #[must_use]
    pub fn new(mut points: Vec<(f64, f64)>) -> Self {
        prepare_knots(&mut points, |p| p.0);
        Self { points }
    }

    #[must_use]
    pub fn sample(&self, x: f64) -> f64 {
        if x.is_nan() {
            return f64::NAN;
        }
        let Some(&(first_x, first_y)) = self.points.first() else {
            return 0.0;
        };
        if x <= first_x || self.points.len() == 1 {
            return first_y;
        }
        let Some(&(last_x, last_y)) = self.points.last() else {
            return first_y;
        };
        if x >= last_x {
            return last_y;
        }
        let idx = self.points.partition_point(|&(px, _)| px <= x);
        if idx == 0 {
            return first_y;
        }
        if idx >= self.points.len() {
            return last_y;
        }
        let (x0, y0) = self.points[idx - 1];
        let (x1, y1) = self.points[idx];
        remap(x, x0, x1, y0, y1)
    }
}

/// Control point `(x, value, derivative)` for a [`CubicHermiteSpline`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HermitePoint {
    pub x: f64,
    pub value: f64,
    pub derivative: f64,
}

impl HermitePoint {
    fn extrapolate(self, x: f64) -> f64 {
        if self.derivative == 0.0 || x == self.x {
            self.value
        } else {
            scaled_offset_term(self.derivative, x, self.x) + self.value
        }
    }
}

/// Cubic Hermite spline with linear extrapolation, the same curve form as Minecraft's
/// terrain shaping splines (evaluated in `f64`, without nesting).
#[derive(Debug, Clone)]
pub struct CubicHermiteSpline {
    points: Vec<HermitePoint>,
}

impl CubicHermiteSpline {
    /// Ignores nonfinite X coordinates and keeps the last point at each repeated X.
    #[must_use]
    pub fn new(mut points: Vec<HermitePoint>) -> Self {
        prepare_knots(&mut points, |p| p.x);
        Self { points }
    }

    #[must_use]
    pub fn sample(&self, x: f64) -> f64 {
        if x.is_nan() {
            return f64::NAN;
        }
        let Some(first) = self.points.first() else {
            return 0.0;
        };
        if self.points.len() == 1 || x <= first.x {
            return first.extrapolate(x);
        }
        let Some(last) = self.points.last() else {
            return first.value;
        };
        if x >= last.x {
            return last.extrapolate(x);
        }
        let idx = self.points.partition_point(|p| p.x <= x);
        if idx == 0 {
            return first.extrapolate(x);
        }
        if idx >= self.points.len() {
            return last.extrapolate(x);
        }
        let p0 = self.points[idx - 1];
        let p1 = self.points[idx];
        if x == p0.x {
            return p0.value;
        }
        let t = inverse_lerp(p0.x, p1.x, x);
        let u = 1.0 - t;
        let value = lerp(p0.value, p1.value, t * t * (1.0 + 2.0 * u));
        let left = u * u * p0.derivative;
        let right = t * t * p1.derivative;
        // h*t and h*(t-1) are the two endpoint offsets.
        let left_term = scaled_offset_term(left, x, p0.x);
        let right_term = scaled_offset_term(right, x, p1.x);
        value + (left_term + right_term)
    }
}

#[inline]
fn scaled_offset_term(weight: f64, x: f64, knot_x: f64) -> f64 {
    if weight == 0.0 {
        return 0.0;
    }
    let dx = x - knot_x;
    if dx.is_finite() {
        weight * dx
    } else if x.is_finite() && knot_x.is_finite() {
        (weight * 2.0) * (0.5 * x - 0.5 * knot_x)
    } else {
        weight * dx
    }
}

fn secant(a: (f64, f64), b: (f64, f64)) -> f64 {
    let dy = b.1 - a.1;
    let dx = b.0 - a.0;
    if dy.is_infinite() || dx.is_infinite() {
        (0.5 * b.1 - 0.5 * a.1) / (0.5 * b.0 - 0.5 * a.0)
    } else {
        dy / dx
    }
}

/// Smooth 1D Catmull-Rom style spline built from `(x, y)` points without manual derivatives.
///
/// Interior tangents are the slope of the parabola through the three neighboring knots, which
/// matches classic Catmull-Rom on uniform spacing and stays exact for quadratics otherwise.
///
/// Extrapolates linearly using the endpoint derivatives outside `[first_x, last_x]`.
#[derive(Debug, Clone)]
pub struct CatmullRomSpline {
    inner: CubicHermiteSpline,
}

impl CatmullRomSpline {
    /// Ignores nonfinite X coordinates and keeps the last point at each repeated X.
    #[must_use]
    pub fn new(mut points: Vec<(f64, f64)>) -> Self {
        prepare_knots(&mut points, |p| p.0);
        let n = points.len();
        let mut hermite = Vec::with_capacity(n);
        for i in 0..n {
            let derivative = if n < 2 {
                0.0
            } else if i == 0 {
                secant(points[0], points[1])
            } else if i + 1 == n {
                secant(points[n - 2], points[n - 1])
            } else {
                let left = secant(points[i - 1], points[i]);
                let right = secant(points[i], points[i + 1]);
                let t = inverse_lerp(points[i - 1].0, points[i + 1].0, points[i].0);
                lerp(left, right, t)
            };
            hermite.push(HermitePoint {
                x: points[i].0,
                value: points[i].1,
                derivative,
            });
        }
        Self {
            inner: CubicHermiteSpline { points: hermite },
        }
    }

    #[must_use]
    pub fn sample(&self, x: f64) -> f64 {
        // Two knots define a line even when its slope is too steep to represent.
        if let [a, b] = self.inner.points.as_slice()
            && a.derivative.is_infinite()
        {
            return remap(x, a.x, b.x, a.value, b.value);
        }
        self.inner.sample(x)
    }
}

/// Overshoot-free Fritsch-Carlson monotone cubic spline for terrain profiles.
///
/// Extrapolates linearly using the endpoint derivatives outside `[first_x, last_x]`.
#[derive(Debug, Clone)]
pub struct MonotoneCubicSpline {
    inner: CubicHermiteSpline,
}

impl MonotoneCubicSpline {
    /// Ignores nonfinite X coordinates and keeps the last point at each repeated X.
    #[must_use]
    pub fn new(mut points: Vec<(f64, f64)>) -> Self {
        prepare_knots(&mut points, |p| p.0);
        let n = points.len();
        if n < 2 {
            let hermite = points
                .into_iter()
                .map(|(x, value)| HermitePoint {
                    x,
                    value,
                    derivative: 0.0,
                })
                .collect();
            return Self {
                inner: CubicHermiteSpline { points: hermite },
            };
        }

        let secants: Vec<_> = points.windows(2).map(|w| secant(w[0], w[1])).collect();
        let mut tangents = vec![0.0; n];
        tangents[0] = if secants[0].is_finite() {
            secants[0]
        } else {
            0.0
        };
        tangents[n - 1] = if secants[n - 2].is_finite() {
            secants[n - 2]
        } else {
            0.0
        };
        for i in 1..n - 1 {
            if !secants[i - 1].is_finite()
                || !secants[i].is_finite()
                || secants[i - 1] == 0.0
                || secants[i] == 0.0
                || secants[i - 1].is_sign_negative() != secants[i].is_sign_negative()
            {
                tangents[i] = 0.0;
            } else {
                tangents[i] = f64::midpoint(secants[i - 1], secants[i]);
            }
        }

        for i in 0..n - 1 {
            let delta = secants[i].abs();
            if delta == 0.0 || !delta.is_finite() {
                tangents[i] = 0.0;
                tangents[i + 1] = 0.0;
                continue;
            }
            // Normalize by the larger tangent before projecting onto the radius-3 disk.
            let largest = tangents[i].abs().max(tangents[i + 1].abs());
            if largest > delta {
                let a = tangents[i] / largest;
                let b = tangents[i + 1] / largest;
                let norm = float::hypot(a, b);
                if delta / largest < norm / 3.0 {
                    tangents[i] = (3.0 * a / norm) * delta;
                    tangents[i + 1] = (3.0 * b / norm) * delta;
                }
            }
        }

        let hermite = points
            .into_iter()
            .zip(tangents)
            .map(|((x, value), derivative)| HermitePoint {
                x,
                value,
                derivative,
            })
            .collect();
        Self {
            inner: CubicHermiteSpline { points: hermite },
        }
    }

    #[must_use]
    pub fn sample(&self, x: f64) -> f64 {
        self.inner.sample(x)
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use super::*;

    #[test]
    fn shaping_primitives_match_identities_and_edge_cases() {
        assert_eq!(lerp(10.0, 20.0, 0.25), 12.5);
        assert_eq!(lerp(-3.0, 7.0, 1.0), 7.0);
        assert_eq!(smoothstep(0.0, 1.0, -1.0), 0.0);
        assert_eq!(smoothstep(0.0, 1.0, 2.0), 1.0);
        assert_eq!(smoothstep(0.0, 1.0, 0.5), 0.5);
        assert_eq!(smootherstep(0.0, 1.0, 0.5), 0.5);
        assert_eq!(smoothstep(3.0, 3.0, 2.9), 0.0);
        assert_eq!(smoothstep(3.0, 3.0, 3.0), 1.0);

        assert_eq!(remap(5.0, 0.0, 10.0, 100.0, 200.0), 150.0);
        assert_eq!(remap_clamped(20.0, 0.0, 10.0, 100.0, 200.0), 200.0);
        assert_eq!(sigmoid(0.0, 5.0), 0.5);
        assert_eq!(logistic_stretch(0.0, 0.5, 6.0), 0.0);
        assert_eq!(logistic_stretch(1.0, 0.5, 6.0), 1.0);
        // Symmetric around the center.
        let lo = logistic_stretch(0.3, 0.5, 6.0);
        let hi = logistic_stretch(0.7, 0.5, 6.0);
        assert!((lo + hi - 1.0).abs() < 1e-12);
        assert!((bias(0.37, 0.5) - 0.37).abs() < 1e-12);
        assert!((gain(0.37, 0.5) - 0.37).abs() < 1e-12);
        assert_eq!(gain(0.5, 0.8), 0.5);
    }

    #[test]
    fn splines_avoid_overflow_in_intermediate_slopes_and_offsets() {
        let end = f64::MIN_POSITIVE / 8.0;
        let curve = CatmullRomSpline::new(vec![(0.0, 0.0), (end, 1.0)]);
        assert_eq!(curve.sample(end / 2.0), 0.5);
        let line = CubicHermiteSpline::new(vec![HermitePoint {
            x: -f64::MAX,
            value: 0.0,
            derivative: 0.25,
        }]);
        assert_eq!(line.sample(f64::MAX), f64::MAX / 2.0);
    }

    #[test]
    fn splines_are_c1_monotone_and_nan_safe() {
        let spline = MonotoneCubicSpline::new(vec![(0.0, 0.0), (1.0, 0.0), (2.0, 1.0), (3.0, 1.0)]);
        let mut prev = spline.sample(0.0);
        for i in 1..=300 {
            let x = f64::from(i) * 0.01;
            let y = spline.sample(x);
            assert!(y >= prev, "spline decreased at x={x}: {prev} -> {y}");
            assert!((0.0..=1.0).contains(&y), "spline overshot at x={x}: {y}");
            prev = y;
        }

        // Steep data forces the Fritsch-Carlson projection.
        let steep =
            MonotoneCubicSpline::new(vec![(0.0, 0.0), (1.0, 0.01), (1.1, 5.0), (3.0, 5.01)]);
        let mut prev = steep.sample(0.0);
        for i in 1..=300 {
            let y = steep.sample(f64::from(i) * 0.01);
            assert!(y >= prev && y <= 5.01);
            prev = y;
        }

        let cr = CatmullRomSpline::new(vec![(0.0, 1.0), (1.0, 3.0), (3.0, 2.0), (4.0, 5.0)]);
        for (x, y) in [(0.0, 1.0), (1.0, 3.0), (3.0, 2.0), (4.0, 5.0)] {
            assert_eq!(cr.sample(x), y);
        }
        // Parabolic interior tangents reproduce a quadratic on uneven spacing.
        let quad = CatmullRomSpline::new(vec![(0.0, 0.0), (1.0, 1.0), (3.0, 9.0)]);
        let probe = 1.0 + 1e-6;
        assert!(((quad.sample(probe) - quad.sample(1.0)) / 1e-6 - 2.0).abs() < 1e-4);

        let hermite = CubicHermiteSpline::new(vec![
            HermitePoint {
                x: 0.0,
                value: 0.0,
                derivative: 1.0,
            },
            HermitePoint {
                x: 2.0,
                value: 3.0,
                derivative: -0.5,
            },
            HermitePoint {
                x: 5.0,
                value: 1.0,
                derivative: 2.0,
            },
        ]);
        let eps = 1e-6;
        let dl = (hermite.sample(2.0) - hermite.sample(2.0 - eps)) / eps;
        let dr = (hermite.sample(2.0 + eps) - hermite.sample(2.0)) / eps;
        assert!((dl + 0.5).abs() < 1e-4 && (dr + 0.5).abs() < 1e-4);
        assert_eq!(hermite.sample(7.0), 5.0);

        assert!(spline.sample(f64::NAN).is_nan());
        assert!(hermite.sample(f64::NAN).is_nan());
        let pw = PiecewiseLinear::new(vec![(1.0, 2.0), (0.0, 1.0), (1.0, 4.0)]);
        assert!(pw.sample(f64::NAN).is_nan());
        assert_eq!(pw.sample(-5.0), 1.0);
        // The last point at a repeated x wins.
        assert_eq!(pw.sample(5.0), 4.0);

        // Extreme secants and endpoint spans stay finite and monotone.
        let steep = MonotoneCubicSpline::new(vec![(0.0, 0.0), (f64::MIN_POSITIVE, 8.0)]);
        let mid = steep.sample(0.5 * f64::MIN_POSITIVE);
        assert!(mid > 0.0 && mid < 8.0, "midpoint out of bounds: {mid}");

        let wide = CubicHermiteSpline::new(vec![
            HermitePoint {
                x: -f64::MAX,
                value: 0.0,
                derivative: 1.0,
            },
            HermitePoint {
                x: f64::MAX,
                value: 0.0,
                derivative: 0.0,
            },
        ]);
        assert!(wide.sample(f64::MAX * 0.5).is_finite());

        assert!(smootherstep(0.0, 1.0, 0.999_999_999_999_999_9) <= 1.0);
        assert!(smoothstep(1.0, 1.0, f64::NAN).is_nan());
        assert!(remap(f64::NAN, 1.0, 1.0, 0.0, 10.0).is_nan());
        assert_eq!(logistic_stretch(0.5, 0.5, f64::INFINITY), 0.5);
    }
}
