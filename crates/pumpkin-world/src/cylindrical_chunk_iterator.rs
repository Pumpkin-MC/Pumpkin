use std::num::NonZero;
use std::sync::OnceLock;

use pumpkin_config::MAX_VIEW_DISTANCE;
use pumpkin_data::chunk_view_lut::CHUNK_VIEW_LUT;
use pumpkin_util::math::vector2::Vector2;

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Cylindrical {
    pub center: Vector2<i32>,
    pub view_distance: NonZero<u8>,
}

impl Cylindrical {
    #[must_use]
    pub const fn new(center: Vector2<i32>, view_distance: NonZero<u8>) -> Self {
        Self {
            center,
            view_distance,
        }
    }

    /// Returns bounds that may include chunks beyond the corners of the view.
    /// Use [`Self::is_within_distance`] for an exact check.
    #[must_use]
    pub fn chunk_bounds(self) -> (Vector2<i32>, Vector2<i32>) {
        let radius = i32::from(self.view_distance.get()) + 2;
        (
            Vector2::new(
                self.center.x.saturating_sub(radius),
                self.center.y.saturating_sub(radius),
            ),
            Vector2::new(
                self.center.x.saturating_add(radius),
                self.center.y.saturating_add(radius),
            ),
        )
    }

    #[inline]
    pub fn changed_chunks(
        old: Self,
        new: Self,
    ) -> (
        impl Iterator<Item = Vector2<i32>>,
        impl Iterator<Item = Vector2<i32>>,
    ) {
        let loading = new
            .all_chunks_within()
            .filter(move |c| !old.is_within_distance(c.x, c.y));

        let unloading = old
            .all_chunks_within()
            .filter(move |c| !new.is_within_distance(c.x, c.y));

        (loading, unloading)
    }

    #[must_use]
    #[inline]
    pub const fn is_within_distance(&self, x: i32, z: i32) -> bool {
        let vd = self.view_distance.get() as i64;
        if vd == 1 {
            return false;
        }
        let dx = (x - self.center.x).abs() as i64 - 2;
        let dz = (z - self.center.y).abs() as i64 - 2;
        let rel_x = if dx > 0 { dx } else { 0 };
        let rel_z = if dz > 0 { dz } else { 0 };

        let hyp_sqr = rel_x * rel_x + rel_z * rel_z;
        hyp_sqr < vd * vd
    }

    /// Returns center-out offsets, caching views larger than the generated table on first use.
    #[must_use]
    pub fn get_offsets(view_distance: u8) -> &'static [(i8, i8)] {
        type Offsets = OnceLock<Vec<(i8, i8)>>;
        static EXTENDED: [Offsets; MAX_VIEW_DISTANCE as usize + 1] =
            [const { OnceLock::new() }; MAX_VIEW_DISTANCE as usize + 1];

        if let Some(offsets) = CHUNK_VIEW_LUT.get(usize::from(view_distance)) {
            return offsets;
        }

        let distance = view_distance.min(MAX_VIEW_DISTANCE);
        EXTENDED[usize::from(distance)].get_or_init(|| {
            let view = Self::new(
                Vector2::new(0, 0),
                NonZero::new(distance).unwrap_or(NonZero::<u8>::MIN),
            );
            let bound = distance as i8 + 1;
            let mut offsets = Vec::new();
            for z in -bound..=bound {
                for x in -bound..=bound {
                    if view.is_within_distance(i32::from(x), i32::from(z)) {
                        offsets.push((x, z));
                    }
                }
            }
            offsets.sort_by_key(|&(x, z)| i32::from(x).pow(2) + i32::from(z).pow(2));
            offsets
        })
    }

    /// Returns an iterator of all chunks within this cylinder.
    #[inline]
    pub fn all_chunks_within(self) -> impl ExactSizeIterator<Item = Vector2<i32>> {
        let offsets = Self::get_offsets(self.view_distance.get());
        offsets.iter().map(move |&(dx, dy)| {
            Vector2::new(self.center.x + i32::from(dx), self.center.y + i32::from(dy))
        })
    }
}

#[cfg(test)]
mod test {

    use std::num::NonZero;

    use super::Cylindrical;
    use pumpkin_util::math::vector2::Vector2;

    #[test]
    fn large_view_tracks_the_outer_edge_when_moving() {
        let distance = NonZero::new(64).unwrap();
        let old = Cylindrical::new(Vector2::new(0, 0), distance);
        let new = Cylindrical::new(Vector2::new(1, 0), distance);
        let (mut loading, mut unloading) = Cylindrical::changed_chunks(old, new);
        assert!(loading.any(|pos| pos == Vector2::new(66, 0)));
        assert!(unloading.any(|pos| pos == Vector2::new(-65, 0)));
    }

    #[test]
    fn bounds() {
        let mut cylinder = Cylindrical::new(Vector2::new(0, 0), NonZero::new(1).unwrap());

        for view_distance in 1..=32 {
            cylinder.view_distance = NonZero::new(view_distance).unwrap();
            let bound = view_distance as i32 + 1;

            let (min, max) = cylinder.chunk_bounds();
            for chunk in cylinder.all_chunks_within() {
                assert!((min.x..=max.x).contains(&chunk.x) && (min.y..=max.y).contains(&chunk.y));
                assert!(chunk.x >= -bound && chunk.x <= bound);
                assert!(chunk.y >= -bound && chunk.y <= bound);
            }

            for x in (-bound - 2)..=(bound + 2) {
                for z in (-bound - 2)..=(bound + 2) {
                    if cylinder.is_within_distance(x, z) {
                        assert!(x >= -bound && x <= bound);
                        assert!(z >= -bound && z <= bound);
                    }
                }
            }
        }
    }

    #[test]
    fn all_chunks_within_capacity_estimation() {
        let mut cylinder = Cylindrical::new(Vector2::new(0, 0), NonZero::new(1).unwrap());

        for distance in 1..=64 {
            cylinder.view_distance = NonZero::new(distance).unwrap();
            let chunks = cylinder.all_chunks_within();
            let estimated_capacity = ((distance as usize + 3).pow(2) * 3167) >> 10;

            assert!(estimated_capacity >= chunks.len(),);
        }
    }
}
