use pumpkin_protocol::java::client::play::{
    CInitializeWorldBorder, CSetBorderCenter, CSetBorderLerpSize, CSetBorderSize,
    CSetBorderWarningDelay, CSetBorderWarningDistance,
};
use pumpkin_util::math::boundingbox::BoundingBox;
use pumpkin_util::math::lerp;
use pumpkin_util::math::vector3::Vector3;

use crate::entity::Entity;
use crate::net::java::JavaClient;

use super::World;

pub(crate) const MAX_SIZE: f64 = 59_999_968.0;

pub struct Worldborder {
    pub center_x: f64,
    pub center_z: f64,
    pub old_diameter: f64,
    pub new_diameter: f64,
    /// Remaining game ticks, as sent to joining players.
    pub speed: i64,
    lerp_duration: i64,
    pub portal_teleport_boundary: i32,
    pub warning_blocks: i32,
    pub warning_time: i32,
    pub damage_per_block: f32,
    pub buffer: f32,
}

impl Worldborder {
    #[must_use]
    pub const fn new(
        x: f64,
        z: f64,
        diameter: f64,
        speed: i64,
        warning_blocks: i32,
        warning_time: i32,
    ) -> Self {
        Self {
            center_x: x,
            center_z: z,
            old_diameter: diameter,
            new_diameter: diameter,
            speed,
            lerp_duration: speed,
            portal_teleport_boundary: 29_999_984,
            warning_blocks,
            warning_time,
            damage_per_block: 0.0,
            buffer: 0.0,
        }
    }

    fn initial_packet(&self) -> CInitializeWorldBorder {
        CInitializeWorldBorder::new(
            self.center_x,
            self.center_z,
            self.current_diameter(),
            self.new_diameter,
            self.speed.into(),
            self.portal_teleport_boundary.into(),
            self.warning_blocks.into(),
            self.warning_time.into(),
        )
    }

    pub fn init_client(&self, client: &JavaClient) {
        if let Ok(data) = client.serialize_packet(&self.initial_packet()) {
            client.try_enqueue_packet(data);
        }
    }

    pub fn set_center(&mut self, world: &World, x: f64, z: f64) {
        self.center_x = x;
        self.center_z = z;

        world.broadcast_packet_all(&CSetBorderCenter::new(self.center_x, self.center_z));
    }

    fn diameter_at(&self, remaining: i64) -> f64 {
        if remaining <= 0 || self.lerp_duration <= 0 {
            return self.new_diameter;
        }
        let duration = self.lerp_duration as f64;
        let progress = (duration - remaining as f64) / duration;
        if progress < 1.0 {
            lerp(progress, self.old_diameter, self.new_diameter)
        } else {
            self.new_diameter
        }
    }

    #[must_use]
    pub fn current_diameter(&self) -> f64 {
        self.diameter_at(self.speed)
    }

    pub const fn tick(&mut self) {
        if self.speed > 0 {
            self.speed -= 1;
            if self.speed == 0 {
                self.old_diameter = self.new_diameter;
                self.lerp_duration = 0;
            }
        }
    }

    fn start_transition(&mut self, diameter: f64, ticks: i64) {
        let current = self.current_diameter();
        self.speed = if current == diameter { 0 } else { ticks.max(0) };
        self.lerp_duration = self.speed;
        self.old_diameter = if self.speed > 0 { current } else { diameter };
        self.new_diameter = diameter;
    }

    pub fn set_diameter(&mut self, world: &World, diameter: f64, speed: Option<i64>) {
        self.start_transition(diameter, speed.unwrap_or_default());
        if self.speed > 0 {
            world.broadcast_packet_all(&CSetBorderLerpSize::new(
                self.old_diameter,
                self.new_diameter,
                self.speed.into(),
            ));
        } else {
            world.broadcast_packet_all(&CSetBorderSize::new(self.new_diameter));
        }
    }

    pub(crate) fn added_diameter(&self, offset: f64, ticks: Option<i64>) -> (f64, Option<i64>) {
        // Only the timed form of /worldborder add extends a running transition.
        (
            self.current_diameter() + offset,
            ticks.map(|extra| self.speed.saturating_add(extra)),
        )
    }

    pub fn add_diameter(&mut self, world: &World, offset: f64, speed: Option<i64>) {
        let (target, ticks) = self.added_diameter(offset, speed);
        self.set_diameter(world, target, ticks);
    }

    pub fn set_warning_delay(&mut self, world: &World, delay: i32) {
        self.warning_time = delay;

        world.broadcast_packet_all(&CSetBorderWarningDelay::new(self.warning_time.into()));
    }

    pub fn set_warning_distance(&mut self, world: &World, distance: i32) {
        self.warning_blocks = distance;

        world.broadcast_packet_all(&CSetBorderWarningDistance::new(self.warning_blocks.into()));
    }

    pub const fn set_damage_buffer(&mut self, buffer: f32) {
        self.buffer = buffer;
    }

    pub const fn set_damage_per_block(&mut self, damage: f32) {
        self.damage_per_block = damage;
    }

    pub fn reset(&mut self, world: &World) {
        *self = Self::new(0.0, 0.0, MAX_SIZE, 0, 5, 300);
        self.damage_per_block = 0.2;
        self.buffer = 5.0;
        world.broadcast_packet_all(&self.initial_packet());
    }

    fn limits(&self) -> [f64; 4] {
        // Java queries moving bounds at partial tick zero (the previous size).
        // On the final tick it immediately switches to the static target.
        let diameter = if self.speed > 0 && self.speed < self.lerp_duration {
            self.diameter_at(self.speed + 1)
        } else {
            self.current_diameter()
        };
        let half = diameter / 2.0;
        let limit = f64::from(self.portal_teleport_boundary.max(0));
        [
            (self.center_x - half).clamp(-limit, limit),
            (self.center_x + half).clamp(-limit, limit),
            (self.center_z - half).clamp(-limit, limit),
            (self.center_z + half).clamp(-limit, limit),
        ]
    }

    #[must_use]
    pub fn get_distance_to_border(&self, x: f64, z: f64) -> f64 {
        self.distance_to_border(x, z)
    }

    /// Pulls `x` and `z` just inside the border.
    #[must_use]
    pub fn clamp_to_bounds(&self, position: Vector3<f64>) -> Vector3<f64> {
        let (x, z) = self.clamp_to_bound(position.x, position.z);
        Vector3::new(x, position.y, z)
    }

    #[must_use]
    pub fn is_within_bounds(&self, x: f64, z: f64, margin: f64) -> bool {
        let [min_x, max_x, min_z, max_z] = self.limits();
        x >= min_x - margin && x < max_x + margin && z >= min_z - margin && z < max_z + margin
    }

    #[must_use]
    pub fn is_inside_close_to_border(&self, entity: &Entity, bounding_box: &BoundingBox) -> bool {
        let pos = entity.pos.load();
        self.inside_close_to_border(pos.x, pos.z, bounding_box)
    }

    fn inside_close_to_border(&self, x: f64, z: f64, bounding_box: &BoundingBox) -> bool {
        let size = (bounding_box.max.x - bounding_box.min.x)
            .abs()
            .max((bounding_box.max.z - bounding_box.min.z).abs())
            .max(1.0);
        self.distance_to_border(x, z) < size * 2.0 && self.is_within_bounds(x, z, size)
    }

    #[must_use]
    pub fn collision_shape_contains(&self, bounding_box: &BoundingBox) -> bool {
        let [min_x, max_x, min_z, max_z] = self.collision_limits();
        bounding_box.min.x >= min_x
            && bounding_box.max.x <= max_x
            && bounding_box.min.z >= min_z
            && bounding_box.max.z <= max_z
    }

    fn collision_limits(&self) -> [f64; 4] {
        let [min_x, max_x, min_z, max_z] = self.limits();
        [min_x.floor(), max_x.ceil(), min_z.floor(), max_z.ceil()]
    }

    pub(super) fn collision_walls(&self) -> [BoundingBox; 4] {
        let [min_x, max_x, min_z, max_z] = self.collision_limits();
        let low = f64::NEG_INFINITY;
        let high = f64::INFINITY;
        [
            BoundingBox::new_array([low, low, low], [min_x, high, high]),
            BoundingBox::new_array([max_x, low, low], [high, high, high]),
            BoundingBox::new_array([low, low, low], [high, high, min_z]),
            BoundingBox::new_array([low, low, max_z], [high, high, high]),
        ]
    }

    #[must_use]
    pub fn contains(&self, x: f64, z: f64) -> bool {
        self.is_within_bounds(x, z, 0.0)
    }

    #[must_use]
    pub fn distance_to_border(&self, x: f64, z: f64) -> f64 {
        let [min_x, max_x, min_z, max_z] = self.limits();
        (x - min_x).min(max_x - x).min(z - min_z).min(max_z - z)
    }

    #[must_use]
    pub fn no_border_collision(&self, x: f64, z: f64, bounding_box: &BoundingBox) -> bool {
        let [min_x, max_x, min_z, max_z] = self.limits();
        !self.inside_close_to_border(x, z, bounding_box)
            || (bounding_box.min.x >= min_x
                && bounding_box.max.x <= max_x
                && bounding_box.min.z >= min_z
                && bounding_box.max.z <= max_z)
    }

    /// Vanilla `WorldBorder.isWithinBounds(AABB)`: checks half-open `[min, max)` border bounds.
    #[must_use]
    pub fn is_within_bounds_aabb(&self, bounding_box: &BoundingBox) -> bool {
        let inset = f64::from(1.0e-5f32);
        self.is_within_bounds(bounding_box.min.x, bounding_box.min.z, 0.0)
            && self.is_within_bounds(bounding_box.max.x - inset, bounding_box.max.z - inset, 0.0)
    }

    #[must_use]
    pub fn contains_block(&self, x: i32, z: i32) -> bool {
        self.contains(f64::from(x), f64::from(z))
            && self.contains(f64::from(x) + 1.0, f64::from(z) + 1.0)
    }

    #[must_use]
    pub fn contains_chunk(&self, chunk_x: i32, chunk_z: i32) -> bool {
        let min_x = f64::from(chunk_x << 4);
        let min_z = f64::from(chunk_z << 4);
        let max_x = f64::from((chunk_x << 4) + 15);
        let max_z = f64::from((chunk_z << 4) + 15);
        self.contains(min_x, min_z) && self.contains(max_x, max_z)
    }

    #[must_use]
    pub fn clamp_block(&self, x: i32, z: i32) -> (i32, i32) {
        let (x, z) = self.clamp_to_bound(f64::from(x), f64::from(z));
        (x.floor() as i32, z.floor() as i32)
    }

    /// Clamps a position into the border on the horizontal axes.
    #[must_use]
    pub fn clamp_to_bound(&self, x: f64, z: f64) -> (f64, f64) {
        let [min_x, max_x, min_z, max_z] = self.limits();
        let margin = f64::from(1.0E-5f32);
        // Keep zero-width borders on the block containing their centre.
        (
            x.min(max_x - margin).max(min_x),
            z.min(max_z - margin).max(min_z),
        )
    }
}

#[cfg(test)]
mod tests {
    use pumpkin_util::math::boundingbox::BoundingBox;
    use pumpkin_util::math::vector3::Vector3;

    use super::Worldborder;

    fn centered_border(diameter: f64) -> Worldborder {
        Worldborder::new(0.0, 0.0, diameter, 0, 5, 300)
    }

    /// `find_safe_location` only falls through to the `clamp_block` fallback
    /// because a zero-width border rejects every candidate it scans: `contains`
    /// reduces to `x >= center && x < center`, which no coordinate satisfies.
    #[test]
    fn a_zero_width_border_contains_no_block() {
        let border = centered_border(0.0);

        assert!(!border.contains_block(0, 0));
        assert!(
            (-32..=32).all(|x| (-32..=32).all(|z| !border.contains_block(x, z))),
            "a zero-width border should contain no block in the portal search area"
        );
    }

    /// `/worldborder set 0` is accepted, because the command's consumer is
    /// `BoundedNumArgumentConsumer::new().min(0.0)` and that bound is inclusive.
    #[test]
    fn clamp_block_handles_a_zero_width_border() {
        let border = centered_border(0.0);

        assert_eq!(border.clamp_block(0, 0), (0, 0));
        assert_eq!(border.clamp_block(100, -100), (0, 0));
    }

    /// A centre off the block grid puts both edges inside the same block, so the
    /// border spans no block boundary even though its diameter is not zero.
    #[test]
    fn clamp_block_handles_a_border_narrower_than_one_block() {
        let border = Worldborder::new(0.5, 0.5, 0.5, 0, 5, 300);

        assert_eq!(border.clamp_block(100, -100), (0, 0));
    }

    #[test]
    fn clamp_block_still_clamps_a_normal_border() {
        let border = centered_border(10.0);

        assert_eq!(border.clamp_block(100, 100), (4, 4));
        assert_eq!(border.clamp_block(-100, -100), (-5, -5));
        assert_eq!(border.clamp_block(2, -3), (2, -3));
    }

    #[test]
    fn collision_walls_respect_the_absolute_coordinate_limit() {
        let border = Worldborder::new(25_000_000.0, -25_000_000.0, 20_000_000.0, 0, 5, 300);
        let inside = BoundingBox::new_array(
            [29_999_982.0, 64.0, -29_999_984.0],
            [29_999_984.0, 65.0, -29_999_983.0],
        );
        let crossing = BoundingBox::new_array(
            [29_999_983.0, 64.0, -29_999_984.0],
            [29_999_985.0, 65.0, -29_999_983.0],
        );
        assert!(!border.contains(29_999_984.0, -25_000_000.0));
        assert!(border.collision_shape_contains(&inside));
        assert!(!border.collision_shape_contains(&crossing));
        assert_eq!(border.collision_walls()[1].min.x, 29_999_984.0);
        assert_eq!(border.collision_walls()[2].max.z, -29_999_984.0);
    }

    #[test]
    fn joining_and_retargeting_use_current_size_while_collisions_use_previous_size() {
        let mut border = centered_border(32.0);
        border.start_transition(16.0, 4);
        border.tick();
        border.tick();
        let join = border.initial_packet();
        assert_eq!(
            (join.old_diameter, join.new_diameter, join.speed.0),
            (24.0, 16.0, 2)
        );
        assert_eq!(border.collision_walls()[1].min.x, 14.0);
        assert_eq!(border.added_diameter(8.0, None), (32.0, None));
        assert_eq!(border.added_diameter(8.0, Some(0)), (32.0, Some(2)));
        assert_eq!(
            border.added_diameter(8.0, Some(i64::MAX)),
            (32.0, Some(i64::MAX))
        );
        border.start_transition(32.0, 2);
        assert_eq!(border.collision_walls()[1].min.x, 12.0);
        border.tick();
        border.tick();
        assert_eq!(border.collision_walls()[1].min.x, 16.0);
        assert_eq!(border.initial_packet().speed.0, 0);
    }

    #[test]
    fn is_within_bounds_aabb_checks_unrounded_border_edges() {
        let border = centered_border(3.0); // [-1.5, 1.5)
        let inside = BoundingBox::new(Vector3::new(-1.5, 0.0, -1.5), Vector3::new(1.5, 2.0, 1.5));
        let crossing_max =
            BoundingBox::new(Vector3::new(1.0, 0.0, 0.0), Vector3::new(1.51, 2.0, 1.0));
        let outside_min =
            BoundingBox::new(Vector3::new(-1.51, 0.0, 0.0), Vector3::new(0.0, 2.0, 1.0));

        assert!(border.is_within_bounds_aabb(&inside));
        assert!(!border.is_within_bounds_aabb(&crossing_max));
        assert!(!border.is_within_bounds_aabb(&outside_min));
    }

    #[test]
    fn contains_chunk_matches_chunk_edges() {
        let border = centered_border(32.0); // [-16.0, 16.0): chunks (-1..=0, -1..=0)
        assert!(border.contains_chunk(0, 0));
        assert!(border.contains_chunk(-1, -1));
        assert!(!border.contains_chunk(1, 0));
        assert!(!border.contains_chunk(-2, 0));

        let border = centered_border(200.0); // [-100, 100)
        assert!(border.contains_chunk(5, -6));
        assert!(!border.contains_chunk(6, 0)); // X = 96..=111
        assert!(!border.contains_chunk(0, -7)); // Z = -112..=-97
    }
}
