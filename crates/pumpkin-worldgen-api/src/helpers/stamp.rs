//! Procedural 3D shape stamping (ellipsoids, capsules, noisy boulders, custom SDFs) with batched
//! FFI flushing.

use pumpkin_worldgen_math::noise::Noise3D;
use pumpkin_worldgen_math::sdf::{Vec3, sd_capsule, sd_ellipsoid, sd_sphere};

use crate::{BlockEntry, NeighborBlockEntry, WorldgenChunkBuffer};

const CENTER_WINDOW: (i32, i32) = (0, 15);
const NEIGHBOR_WINDOW: (i32, i32) = (-16, 31);

/// `DimensionType.MIN_Y` / `MAX_Y`: no dimension extends past these, so huge SDF radii can never
/// loop over an unbounded Y range.
const MIN_Y: i32 = -2032;
const MAX_Y: i32 = 2031;

/// Bounding box padding factor over `|amplitude|` for noise-displaced boulders.
const NOISE_BOUND_PADDING: f64 = 1.1;

/// Collects procedurally stamped blocks in chunk-local or 3x3-neighbor coordinates and flushes
/// them to the host in a single batch call.
#[derive(Debug, Clone)]
pub struct StampBuilder {
    neighbor_mode: bool,
    min_y: i32,
    max_y: i32,
    entries: Vec<NeighborBlockEntry>,
    center_scratch: Vec<BlockEntry>,
}

impl Default for StampBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl StampBuilder {
    /// Creates a stamp builder restricted to the center chunk (`dx`, `dz` in `0..16`), with Y
    /// bounded only by the dimension limits (`-2032..=2031`).
    ///
    /// Prefer [`Self::for_chunk`]: with these loose bounds a very tall shape evaluates its SDF
    /// over thousands of rows and can exhaust the phase fuel budget.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            neighbor_mode: false,
            min_y: MIN_Y,
            max_y: MAX_Y,
            entries: Vec::new(),
            center_scratch: Vec::new(),
        }
    }

    /// Creates a stamp builder spanning the 3x3 feature neighbor window (`dx`, `dz` in `-16..32`),
    /// with Y bounded only by the dimension limits (`-2032..=2031`).
    ///
    /// Prefer [`Self::for_chunk_neighbor`] for the same fuel reason as [`Self::new`].
    #[must_use]
    pub const fn new_neighbor() -> Self {
        Self {
            neighbor_mode: true,
            min_y: MIN_Y,
            max_y: MAX_Y,
            entries: Vec::new(),
            center_scratch: Vec::new(),
        }
    }

    /// Creates a center-chunk stamp builder whose Y bounds match `chunk`.
    #[must_use]
    pub fn for_chunk(chunk: &WorldgenChunkBuffer) -> Self {
        let (min_y, max_y) = chunk_y_bounds(chunk);
        Self::new().with_y_bounds(min_y, max_y)
    }

    /// Creates a 3x3-neighbor stamp builder whose Y bounds match `chunk`.
    #[must_use]
    pub fn for_chunk_neighbor(chunk: &WorldgenChunkBuffer) -> Self {
        let (min_y, max_y) = chunk_y_bounds(chunk);
        Self::new_neighbor().with_y_bounds(min_y, max_y)
    }

    /// Clamps stamped Y coordinates to `min_y..=max_y`.
    #[must_use]
    pub const fn with_y_bounds(mut self, min_y: i32, max_y: i32) -> Self {
        self.min_y = min_y;
        self.max_y = max_y;
        self
    }

    /// Active `(min_xz, max_xz)` inclusive write window.
    #[must_use]
    pub const fn window(&self) -> (i32, i32) {
        if self.neighbor_mode {
            NEIGHBOR_WINDOW
        } else {
            CENTER_WINDOW
        }
    }

    /// Number of queued block placements.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether no blocks are queued.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Queued block placements in chunk-relative coordinates `(dx, y, dz)`.
    #[must_use]
    pub fn entries(&self) -> &[NeighborBlockEntry] {
        &self.entries
    }

    /// Clears all queued placements without deallocating capacity.
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// Queues a single block at chunk-relative `(dx, y, dz)` if within the active XZ and Y bounds.
    pub fn set(&mut self, dx: i32, y: i32, dz: i32, state_id: u16) {
        let (min_xz, max_xz) = self.window();
        if dx < min_xz
            || dx > max_xz
            || dz < min_xz
            || dz > max_xz
            || y < self.min_y
            || y > self.max_y
        {
            return;
        }
        #[expect(clippy::cast_possible_truncation, reason = "clamped to -16..=31")]
        self.entries
            .push(NeighborBlockEntry::new(dx as i8, y, dz as i8, state_id));
    }

    /// Stamps any custom signed distance field over the axis-aligned bounding box `min..=max`.
    ///
    /// `sdf` receives each block center `(dx + 0.5, y + 0.5, dz + 0.5)` in chunk-relative
    /// coordinates and places `state_id` wherever `sdf(p) <= 0.0` and `replace(dx, y, dz)` is
    /// `true`. Pairs directly with `pumpkin_worldgen_math::sdf` primitives and smooth booleans.
    pub fn stamp_sdf<S, F>(&mut self, min: Vec3, max: Vec3, state_id: u16, sdf: S, mut replace: F)
    where
        S: FnMut(Vec3) -> f64,
        F: FnMut(i32, i32, i32) -> bool,
    {
        self.stamp_sdf_with(min, max, sdf, |dx, y, dz| {
            replace(dx, y, dz).then_some(state_id)
        });
    }

    /// Stamps any signed distance field over `min..=max` like [`Self::stamp_sdf`], choosing each
    /// block's state with `state_at(dx, y, dz)`; `None` leaves the block alone.
    ///
    /// Use it for shapes made of several blocks, such as mossy tops, ore veins or striped rock.
    pub fn stamp_sdf_with<S, F>(&mut self, min: Vec3, max: Vec3, mut sdf: S, mut state_at: F)
    where
        S: FnMut(Vec3) -> f64,
        F: FnMut(i32, i32, i32) -> Option<u16>,
    {
        if !vec3_is_finite(min) || !vec3_is_finite(max) {
            return;
        }
        self.stamp_bounds(
            min.x.min(max.x),
            min.x.max(max.x),
            min.y.min(max.y),
            min.y.max(max.y),
            min.z.min(max.z),
            min.z.max(max.z),
            |dx, y, dz| {
                let p = Vec3::new(f64::from(dx) + 0.5, f64::from(y) + 0.5, f64::from(dz) + 0.5);
                if sdf(p) <= 0.0 {
                    state_at(dx, y, dz)
                } else {
                    None
                }
            },
        );
    }

    /// Stamps an axis-aligned ellipsoid centered at `center` with radii `(rx, ry, rz)`.
    ///
    /// Coordinates are chunk-relative (`dx`, `world_y`, `dz`). `replace(dx, y, dz)` filters
    /// which coordinates may be overwritten.
    pub fn stamp_ellipsoid<F>(
        &mut self,
        center: Vec3,
        rx: f64,
        ry: f64,
        rz: f64,
        state_id: u16,
        replace: F,
    ) where
        F: FnMut(i32, i32, i32) -> bool,
    {
        if !vec3_is_finite(center)
            || !rx.is_finite()
            || !ry.is_finite()
            || !rz.is_finite()
            || rx <= 0.0
            || ry <= 0.0
            || rz <= 0.0
        {
            return;
        }
        let radii = Vec3::new(rx, ry, rz);
        self.stamp_sdf(
            Vec3::new(center.x - rx, center.y - ry, center.z - rz),
            Vec3::new(center.x + rx, center.y + ry, center.z + rz),
            state_id,
            |p| sd_ellipsoid(p - center, radii),
            replace,
        );
    }

    /// Stamps a 3D capsule connecting `p0` to `p1` with radius `radius` (branches, bridges,
    /// stalactites, cave tunnels).
    pub fn stamp_capsule<F>(&mut self, p0: Vec3, p1: Vec3, radius: f64, state_id: u16, replace: F)
    where
        F: FnMut(i32, i32, i32) -> bool,
    {
        if !vec3_is_finite(p0) || !vec3_is_finite(p1) || !radius.is_finite() || radius <= 0.0 {
            return;
        }
        self.stamp_sdf(
            Vec3::new(
                p0.x.min(p1.x) - radius,
                p0.y.min(p1.y) - radius,
                p0.z.min(p1.z) - radius,
            ),
            Vec3::new(
                p0.x.max(p1.x) + radius,
                p0.y.max(p1.y) + radius,
                p0.z.max(p1.z) + radius,
            ),
            state_id,
            |p| sd_capsule(p, p0, p1, radius),
            replace,
        );
    }

    /// Stamps a noise-displaced boulder centered at `center` with base `radius`.
    ///
    /// Assumes `noise.sample_3d` stays roughly within `[-1.0, 1.0]`. The bounding box is padded to
    /// `radius + |amplitude| * 1.1`, so unnormalized noise beyond `±1.1` gets clipped flat.
    /// `noise` is sampled in chunk-relative coordinates, so use neighbor mode in the `features`
    /// phase to avoid seams across chunk borders.
    #[expect(clippy::too_many_arguments, reason = "explicit boulder parameters")]
    pub fn stamp_noisy_boulder<N, F>(
        &mut self,
        center: Vec3,
        radius: f64,
        noise: &N,
        frequency: f64,
        amplitude: f64,
        state_id: u16,
        replace: F,
    ) where
        N: Noise3D + ?Sized,
        F: FnMut(i32, i32, i32) -> bool,
    {
        if !vec3_is_finite(center)
            || !radius.is_finite()
            || radius <= 0.0
            || !frequency.is_finite()
            || !amplitude.is_finite()
        {
            return;
        }
        let extent = radius + amplitude.abs() * NOISE_BOUND_PADDING;
        self.stamp_sdf(
            Vec3::new(center.x - extent, center.y - extent, center.z - extent),
            Vec3::new(center.x + extent, center.y + extent, center.z + extent),
            state_id,
            |p| {
                let disp =
                    noise.sample_3d(p.x * frequency, p.y * frequency, p.z * frequency) * amplitude;
                sd_sphere(p - center, radius) + disp
            },
            replace,
        );
    }

    /// Flushes queued blocks to `chunk` in a single batch FFI call and clears the buffer.
    ///
    /// Neighbor-mode builders require host neighbor access (the `features` phase). Without it,
    /// only center-chunk entries are written, out-of-center entries are discarded, and the queue
    /// is still cleared.
    pub fn flush(&mut self, chunk: &WorldgenChunkBuffer) {
        if self.entries.is_empty() {
            return;
        }
        if self.neighbor_mode {
            if chunk.has_neighbor_access() {
                chunk.set_neighbor_blocks_batch(&self.entries);
            } else {
                self.center_scratch.clear();
                self.center_scratch.extend(
                    self.entries
                        .iter()
                        .filter(|e| (0..16).contains(&e.dx) && (0..16).contains(&e.dz))
                        .map(|e| {
                            BlockEntry::new(
                                e.dx.cast_unsigned(),
                                e.y,
                                e.dz.cast_unsigned(),
                                e.state_id,
                            )
                        }),
                );
                let dropped = self.entries.len() - self.center_scratch.len();
                if dropped > 0 {
                    tracing::debug!(
                        dropped,
                        "StampBuilder::flush dropped neighbor blocks because host neighbor access is unavailable"
                    );
                }
                if !self.center_scratch.is_empty() {
                    chunk.set_blocks_batch(&self.center_scratch);
                }
            }
        } else {
            // Center mode already clamped every entry to `0..16`.
            self.center_scratch.clear();
            self.center_scratch.extend(self.entries.iter().map(|e| {
                BlockEntry::new(e.dx.cast_unsigned(), e.y, e.dz.cast_unsigned(), e.state_id)
            }));
            chunk.set_blocks_batch(&self.center_scratch);
        }
        self.entries.clear();
    }

    #[expect(clippy::too_many_arguments, reason = "3D bounding box limits")]
    fn stamp_bounds<F>(
        &mut self,
        min_x: f64,
        max_x: f64,
        min_y: f64,
        max_y: f64,
        min_z: f64,
        max_z: f64,
        mut state_at: F,
    ) where
        F: FnMut(i32, i32, i32) -> Option<u16>,
    {
        let (win_min, win_max) = self.window();
        #[expect(clippy::cast_possible_truncation, reason = "clamped to small window")]
        let x0 = ((min_x - 0.5).ceil() as i32).max(win_min);
        #[expect(clippy::cast_possible_truncation, reason = "clamped to small window")]
        let x1 = ((max_x - 0.5).floor() as i32).min(win_max);
        #[expect(
            clippy::cast_possible_truncation,
            reason = "clamped to builder Y bounds"
        )]
        let y0 = ((min_y - 0.5).ceil() as i32).max(self.min_y);
        #[expect(
            clippy::cast_possible_truncation,
            reason = "clamped to builder Y bounds"
        )]
        let y1 = ((max_y - 0.5).floor() as i32).min(self.max_y);
        #[expect(clippy::cast_possible_truncation, reason = "clamped to small window")]
        let z0 = ((min_z - 0.5).ceil() as i32).max(win_min);
        #[expect(clippy::cast_possible_truncation, reason = "clamped to small window")]
        let z1 = ((max_z - 0.5).floor() as i32).min(win_max);

        if x0 > x1 || y0 > y1 || z0 > z1 {
            return;
        }
        for y in y0..=y1 {
            for z in z0..=z1 {
                for x in x0..=x1 {
                    if let Some(state) = state_at(x, y, z) {
                        self.set(x, y, z, state);
                    }
                }
            }
        }
    }
}

fn chunk_y_bounds(chunk: &WorldgenChunkBuffer) -> (i32, i32) {
    let height = chunk.get_height();
    let min_y = chunk.get_min_y();
    if height == 0 {
        (0, -1)
    } else {
        (min_y, min_y.saturating_add_unsigned(height - 1))
    }
}

const fn vec3_is_finite(v: Vec3) -> bool {
    v.x.is_finite() && v.y.is_finite() && v.z.is_finite()
}

#[cfg(test)]
mod tests {
    use pumpkin_worldgen_math::noise::Perlin;
    use pumpkin_worldgen_math::sdf::{Vec3, op_smooth_union, sd_sphere};

    use super::StampBuilder;

    #[test]
    fn stamp_ellipsoid_and_capsule_respect_window_and_predicate() {
        let mut stamp = StampBuilder::new().with_y_bounds(60, 70);
        stamp.stamp_ellipsoid(Vec3::new(0.5, 64.5, 0.5), 2.5, 2.5, 2.5, 1, |_, _, _| true);
        assert!(!stamp.is_empty());
        assert!(
            stamp
                .entries()
                .iter()
                .all(|e| (0..16).contains(&e.dx) && (0..16).contains(&e.dz))
        );

        let mut neighbor_stamp = StampBuilder::new_neighbor();
        neighbor_stamp.stamp_capsule(
            Vec3::new(-2.0, 64.5, 8.5),
            Vec3::new(3.0, 64.5, 8.5),
            1.2,
            2,
            |_, y, _| y == 64,
        );
        assert!(neighbor_stamp.entries().iter().any(|e| e.dx < 0));
        assert!(neighbor_stamp.entries().iter().all(|e| e.y == 64));

        let perlin = Perlin::new(7);
        let mut boulder = StampBuilder::new();
        boulder.stamp_noisy_boulder(
            Vec3::new(8.5, 64.5, 8.5),
            3.0,
            &perlin,
            0.25,
            0.75,
            3,
            |_, _, _| true,
        );
        assert!(!boulder.is_empty());

        let mut smooth = StampBuilder::new();
        smooth.stamp_sdf(
            Vec3::new(2.0, 60.0, 2.0),
            Vec3::new(14.0, 70.0, 14.0),
            4,
            |p| {
                let d1 = sd_sphere(p - Vec3::new(6.5, 65.5, 8.5), 2.5);
                let d2 = sd_sphere(p - Vec3::new(10.5, 65.5, 8.5), 2.5);
                op_smooth_union(d1, d2, 1.5)
            },
            |_, _, _| true,
        );
        assert!(
            smooth
                .entries()
                .iter()
                .any(|e| e.dx == 8 && e.y == 65 && e.dz == 8)
        );

        // NaN endpoint and huge Y radius must not stamp or hang.
        let mut guarded = StampBuilder::new().with_y_bounds(60, 62);
        guarded.stamp_sdf(
            Vec3::new(f64::NAN, 60.0, 0.0),
            Vec3::new(5.0, 62.0, 5.0),
            1,
            |_| -1.0,
            |_, _, _| true,
        );
        assert!(guarded.is_empty());
        guarded.stamp_ellipsoid(Vec3::new(8.5, 61.5, 8.5), 1.0, 1e9, 1.0, 1, |_, _, _| true);
        assert!(guarded.entries().iter().all(|e| (60..=62).contains(&e.y)));

        // Block centers outside [min, max] must not be stamped.
        let mut clipped = StampBuilder::new().with_y_bounds(60, 65);
        clipped.stamp_sdf(
            Vec3::new(0.5, 60.5, 0.5),
            Vec3::new(1.9, 61.9, 1.9),
            1,
            |_| -1.0,
            |_, _, _| true,
        );
        assert!(
            clipped
                .entries()
                .iter()
                .all(|e| e.dx <= 1 && e.y <= 61 && e.dz <= 1)
        );
    }
}
