//! Signed Distance Field (SDF) 3D primitives and smooth boolean operators.

use crate::float;

/// Lightweight 3D vector for SDF evaluation.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Vec3 {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

impl core::ops::Add for Vec3 {
    type Output = Self;

    #[inline]
    fn add(self, other: Self) -> Self {
        Self::new(self.x + other.x, self.y + other.y, self.z + other.z)
    }
}

impl core::ops::Sub for Vec3 {
    type Output = Self;

    #[inline]
    fn sub(self, other: Self) -> Self {
        Self::new(self.x - other.x, self.y - other.y, self.z - other.z)
    }
}

impl core::ops::Mul<f64> for Vec3 {
    type Output = Self;

    #[inline]
    fn mul(self, s: f64) -> Self {
        Self::new(self.x * s, self.y * s, self.z * s)
    }
}

impl Vec3 {
    #[inline]
    #[must_use]
    pub const fn new(x: f64, y: f64, z: f64) -> Self {
        Self { x, y, z }
    }

    #[inline]
    #[must_use]
    pub fn scale(self, s: f64) -> Self {
        self * s
    }

    #[inline]
    #[must_use]
    pub fn dot(self, other: Self) -> f64 {
        self.x * other.x + self.y * other.y + self.z * other.z
    }

    #[inline]
    #[must_use]
    pub fn length(self) -> f64 {
        float::hypot(float::hypot(self.x, self.y), self.z)
    }

    const fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite() && self.z.is_finite()
    }

    #[inline]
    #[must_use]
    pub const fn abs(self) -> Self {
        Self::new(self.x.abs(), self.y.abs(), self.z.abs())
    }
}

/// Signed distance to a sphere centered at the origin with `radius`.
#[inline]
#[must_use]
pub fn sd_sphere(p: Vec3, radius: f64) -> f64 {
    p.length() - radius
}

/// Approximate signed distance to an axis-aligned ellipsoid with radii `r`.
#[inline]
#[must_use]
pub fn sd_ellipsoid(p: Vec3, r: Vec3) -> f64 {
    if !(r.x > 0.0 && r.y > 0.0 && r.z > 0.0) {
        return f64::NAN;
    }
    let p = p.abs();
    if p == Vec3::default() {
        return -r.x.min(r.y).min(r.z);
    }
    let q = Vec3::new(p.x / r.x, p.y / r.y, p.z / r.z);
    let k0 = q.length();
    let k1 = Vec3::new(q.x / r.x, q.y / r.y, q.z / r.z).length();
    if k0.is_normal() && k1.is_normal() {
        return (k0 / k1) * (k0 - 1.0);
    }
    if (p.x.is_infinite() || p.y.is_infinite() || p.z.is_infinite())
        && r.x.is_finite()
        && r.y.is_finite()
        && r.z.is_finite()
        && !p.x.is_nan()
        && !p.y.is_nan()
        && !p.z.is_nan()
    {
        return f64::INFINITY;
    }

    // The IQ estimate is the signed distance to the supporting plane with normal p/r².
    // Recover its direction when a squared inverse radius exceeds the exponent range.
    let log_normal = Vec3::new(
        float::ln(p.x) - 2.0 * float::ln(r.x),
        float::ln(p.y) - 2.0 * float::ln(r.y),
        float::ln(p.z) - 2.0 * float::ln(r.z),
    );
    let max = log_normal.x.max(log_normal.y).max(log_normal.z);
    let normal = Vec3::new(
        float::exp(log_normal.x - max),
        float::exp(log_normal.y - max),
        float::exp(log_normal.z - max),
    );
    let unit = normal.scale(1.0 / normal.length());
    p.dot(unit) - Vec3::new(r.x * unit.x, r.y * unit.y, r.z * unit.z).length()
}

fn segment_parameter(offset: Vec3, segment: Vec3) -> f64 {
    let scale = segment.x.abs().max(segment.y.abs()).max(segment.z.abs());
    if scale == 0.0 {
        return 0.0;
    }
    let direction = Vec3::new(segment.x / scale, segment.y / scale, segment.z / scale);
    let offset_scale = offset.x.abs().max(offset.y.abs()).max(offset.z.abs());
    if offset_scale == 0.0 {
        return 0.0;
    }
    let scaled_offset = Vec3::new(
        offset.x / offset_scale,
        offset.y / offset_scale,
        offset.z / offset_scale,
    );
    let proj = scaled_offset.dot(direction) / direction.dot(direction);
    if proj <= 0.0 {
        return 0.0;
    }
    let ratio = offset_scale / scale;
    if ratio >= 1.0 / proj {
        1.0
    } else {
        (ratio * proj).clamp(0.0, 1.0)
    }
}

/// Signed distance to a capsule segment from `a` to `b` with `radius`.
#[inline]
#[must_use]
pub fn sd_capsule(p: Vec3, a: Vec3, b: Vec3, radius: f64) -> f64 {
    let pa = p - a;
    let ba = b - a;
    if (!pa.is_finite() || !ba.is_finite()) && a.is_finite() && b.is_finite() && p.is_finite() {
        // Subtract the radius at the same scale so the unsigned distance need not fit.
        return 2.0 * sd_capsule(p.scale(0.5), a.scale(0.5), b.scale(0.5), radius * 0.5);
    }
    let h = segment_parameter(pa, ba);
    if h == 1.0 {
        (p - b).length() - radius
    } else {
        (pa - ba.scale(h)).length() - radius
    }
}

/// Signed distance to a vertical cylinder centered at the origin with `radius` and `half_height`.
#[inline]
#[must_use]
pub fn sd_cylinder(p: Vec3, radius: f64, half_height: f64) -> f64 {
    let dx = float::hypot(p.x, p.z) - radius;
    let dy = p.y.abs() - half_height;
    float::hypot(dx.max(0.0), dy.max(0.0)) + dx.max(dy).min(0.0)
}

/// Signed distance to a capped vertical cone with base `r_bottom`, top `r_top`, and `half_height`.
#[inline]
#[must_use]
pub fn sd_cone(p: Vec3, r_bottom: f64, r_top: f64, half_height: f64) -> f64 {
    if (half_height.abs() > f64::MAX / 2.0 || !(half_height - p.y).is_finite())
        && half_height.is_finite()
        && p.y.is_finite()
    {
        return 2.0 * sd_cone(p.scale(0.5), r_bottom * 0.5, r_top * 0.5, half_height * 0.5);
    }
    let qx = float::hypot(p.x, p.z);
    let qy = p.y;
    let k1x = r_top;
    let k1y = half_height;
    let k2x = r_top - r_bottom;
    let k2y = 2.0 * half_height;
    let cax = qx - qx.min(if qy < 0.0 { r_bottom } else { r_top });
    let cay = qy.abs() - half_height;
    let t = segment_parameter(Vec3::new(k1x - qx, k1y - qy, 0.0), Vec3::new(k2x, k2y, 0.0));
    let cbx = qx - k1x + k2x * t;
    let cby = qy - k1y + k2y * t;
    let s = if cbx < 0.0 && cay < 0.0 { -1.0 } else { 1.0 };
    s * float::hypot(cax, cay).min(float::hypot(cbx, cby))
}

/// Signed distance to a horizontal torus in the XZ plane with `major_radius` and `minor_radius`.
#[inline]
#[must_use]
pub fn sd_torus(p: Vec3, major_radius: f64, minor_radius: f64) -> f64 {
    let radial = float::hypot(p.x, p.z);
    let q = radial - major_radius;
    let length = float::hypot(q, p.y);
    if minor_radius > major_radius && q < 0.0 && -q / length > major_radius / minor_radius {
        // A spindle torus truncates the meridional circle at the rotation axis.
        let cusp = minor_radius
            * float::sqrt(
                ((minor_radius - major_radius) / minor_radius)
                    * (1.0 + major_radius / minor_radius),
            );
        return -float::hypot(radial, p.y.abs() - cusp);
    }
    length - minor_radius
}

/// Signed distance to an axis-aligned box with half-extents `half_extents`.
#[inline]
#[must_use]
pub fn sd_box(p: Vec3, half_extents: Vec3) -> f64 {
    let q = p.abs() - half_extents;
    let outside = Vec3::new(q.x.max(0.0), q.y.max(0.0), q.z.max(0.0)).length();
    let inside = q.x.max(q.y.max(q.z)).min(0.0);
    outside + inside
}

/// Boolean union (`min(d1, d2)`).
#[inline]
#[must_use]
pub const fn op_union(d1: f64, d2: f64) -> f64 {
    d1.min(d2)
}

/// Boolean subtraction (`d2` minus `d1`), matching [`op_smooth_subtract`].
#[inline]
#[must_use]
pub const fn op_subtract(d1: f64, d2: f64) -> f64 {
    (-d1).max(d2)
}

/// Boolean intersection (`max(d1, d2)`).
#[inline]
#[must_use]
pub const fn op_intersect(d1: f64, d2: f64) -> f64 {
    d1.max(d2)
}

/// Polynomial smooth union that blends where `|d1 - d2| < k`.
///
/// This `k` is the full blend width, four times the `k` in Inigo Quilez's quadratic `smin`.
#[inline]
#[must_use]
pub fn op_smooth_union(d1: f64, d2: f64, k: f64) -> f64 {
    if d1.is_nan() || d2.is_nan() || k.is_nan() {
        return f64::NAN;
    }
    let d = op_union(d1, d2);
    if k <= 0.0 {
        return d;
    }
    if d1 == d2 && d1.is_infinite() {
        return d1;
    }
    let gap = (d1 - d2).abs();
    if gap >= k {
        return d;
    }
    if k.is_infinite() {
        return f64::NEG_INFINITY;
    }
    let overlap = k - gap;
    d - 0.25 * (overlap / k) * overlap
}

/// Polynomial smooth subtraction (`d2` minus `d1`) with blend radius `k`.
#[inline]
#[must_use]
pub fn op_smooth_subtract(d1: f64, d2: f64, k: f64) -> f64 {
    -op_smooth_union(d1, -d2, k)
}

/// Polynomial smooth intersection with blend radius `k`.
#[inline]
#[must_use]
pub fn op_smooth_intersect(d1: f64, d2: f64, k: f64) -> f64 {
    -op_smooth_union(-d1, -d2, k)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_projections_preserve_representable_distances() {
        let a = Vec3::new(-1e308, 0.0, 0.0);
        let b = Vec3::new(-5e307, 0.0, 0.0);
        assert_eq!(sd_capsule(Vec3::new(1e308, 0.0, 0.0), a, b, 1.0), 1.5e308);
        let r = 1.3e308;
        let d = sd_capsule(Vec3::new(0.0, r, r), a, a.scale(-1.0), r);
        assert!((d / r - (core::f64::consts::SQRT_2 - 1.0)).abs() < 1e-15);
        assert_eq!(sd_cone(Vec3::default(), 2.0, 1.0, 1e308), -1.5);
    }

    #[test]
    fn sdf_primitives_and_booleans_match_analytic_properties() {
        assert!((sd_sphere(Vec3::new(3.0, 4.0, 0.0), 2.0) - 3.0).abs() < 1e-12);
        assert!(
            (sd_box(Vec3::new(0.0, 0.0, 0.0), Vec3::new(2.0, 3.0, 4.0)) - (-2.0)).abs() < 1e-12
        );
        assert!((sd_box(Vec3::new(5.0, 0.0, 0.0), Vec3::new(2.0, 3.0, 4.0)) - 3.0).abs() < 1e-12);
        assert!((sd_cylinder(Vec3::new(5.0, 0.0, 0.0), 2.0, 3.0) - 3.0).abs() < 1e-12);
        assert!((sd_cylinder(Vec3::new(0.0, 0.0, 0.0), 2.0, 3.0) - (-2.0)).abs() < 1e-12);
        assert!((sd_torus(Vec3::new(5.0, 0.0, 0.0), 3.0, 1.0) - 1.0).abs() < 1e-12);
        assert!((sd_torus(Vec3::new(3.0, 0.0, 0.0), 3.0, 1.0) - (-1.0)).abs() < 1e-12);
        assert!(
            (sd_capsule(
                Vec3::new(0.0, 5.0, 0.0),
                Vec3::new(0.0, 0.0, 0.0),
                Vec3::new(0.0, 3.0, 0.0),
                1.0
            ) - 1.0)
                .abs()
                < 1e-12
        );
        assert!(sd_cone(Vec3::new(0.0, 0.0, 0.0), 4.0, 2.0, 5.0) < 0.0);
        assert!((sd_cone(Vec3::new(0.0, 8.0, 0.0), 4.0, 2.0, 5.0) - 3.0).abs() < 1e-12);
        assert!(sd_ellipsoid(Vec3::new(0.0, 0.0, 0.0), Vec3::new(2.0, 3.0, 4.0)) < 0.0);
        assert!(sd_ellipsoid(Vec3::new(2.0, 0.0, 0.0), Vec3::new(2.0, 3.0, 4.0)).abs() < 1e-12);

        let d1 = sd_sphere(Vec3::new(0.0, 0.0, 0.0), 1.0);
        let d2 = sd_sphere(Vec3::new(1.0, 0.0, 0.0), 1.0);
        assert!((op_smooth_union(d1, d2, 0.0) - op_union(d1, d2)).abs() < 1e-12);
        assert!((op_smooth_union(d1, d2, 0.5) - op_smooth_union(d2, d1, 0.5)).abs() < 1e-12);
        assert!(op_smooth_union(d1, d2, 0.5) <= op_union(d1, d2));
        assert!(op_smooth_intersect(d1, d2, 0.5) >= op_intersect(d1, d2));
        assert!(op_smooth_subtract(d1, d2, 0.5) >= op_subtract(d1, d2));
        assert_eq!(
            op_smooth_union(f64::INFINITY, f64::INFINITY, 1.0),
            f64::INFINITY
        );
        assert!(op_smooth_union(f64::NAN, 1.0, 0.0).is_nan());
        assert_eq!(
            sd_ellipsoid(Vec3::new(f64::INFINITY, 0.0, 0.0), Vec3::new(1.0, 1.0, 1.0)),
            f64::INFINITY
        );
        assert!(
            (sd_capsule(
                Vec3::new(9.5e307, 9.5e307, 0.0),
                Vec3::new(0.0, 0.0, 0.0),
                Vec3::new(1e308, 1e308, 0.0),
                1.0
            ) + 1.0)
                .abs()
                < 1e-12
        );
        assert!(
            (sd_capsule(
                Vec3::new(0.0, 0.0, 0.0),
                Vec3::new(-1e308, 0.0, 0.0),
                Vec3::new(1e308, 0.0, 0.0),
                1.0
            ) + 1.0)
                .abs()
                < 1e-12
        );
        // Tiny segment with normal perpendicular offset must not overflow offset / scale.
        assert!(
            sd_capsule(
                Vec3::new(4.5, 9.5, 0.5),
                Vec3::new(0.0, 0.5, 0.5),
                Vec3::new(3e-308, 0.5, 0.5),
                12.0
            ) < 0.0
        );
    }
}
