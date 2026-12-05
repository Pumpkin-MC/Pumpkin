use pumpkin_data::fluid::Fluid;
use pumpkin_data::tag::Taggable;
use pumpkin_data::{Block, BlockDirection, BlockState};
use pumpkin_util::math::{boundingbox::BoundingBox, position::BlockPos, vector3::Vector3};

use crate::world::BlockAccessor;

/// Block shape selection mode for [`ClipContext`], matching vanilla `ClipContext.Block`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipBlock {
    /// Tests physical collision shapes (`BlockState::collision_shapes`).
    Collider,
    /// Tests outline selection shapes (`BlockState::outline_shapes`).
    Outline,
    /// Tests visual occlusion shapes (`BlockState::visual_shapes`) for line-of-sight.
    Visual,
    /// Tests full block shape for blocks in `#minecraft:fall_damage_resetting`.
    FallDamageResetting,
}

/// Fluid selection mode for [`ClipContext`], matching vanilla `ClipContext.Fluid`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipFluid {
    /// Ignores all fluids.
    None,
    /// Hits source fluid blocks and waterlogged blocks.
    SourceOnly,
    /// Hits any non-empty fluid.
    Any,
    /// Hits water (source or flowing) and waterlogged blocks.
    Water,
}

/// Context for raycasting / line segment clipping against the world, matching vanilla `ClipContext`.
#[derive(Clone, Debug)]
pub struct ClipContext {
    pub from: Vector3<f64>,
    pub to: Vector3<f64>,
    pub block: ClipBlock,
    pub fluid: ClipFluid,
}

impl ClipContext {
    #[must_use]
    pub const fn new(
        from: Vector3<f64>,
        to: Vector3<f64>,
        block: ClipBlock,
        fluid: ClipFluid,
    ) -> Self {
        Self {
            from,
            to,
            block,
            fluid,
        }
    }
}

/// Result of clipping a ray against blocks and fluids in the world, matching vanilla `BlockHitResult`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BlockHitResult {
    /// The exact world coordinate of the hit, or the end position if the ray missed.
    pub location: Vector3<f64>,
    /// The block face that was hit, or the nearest face to the incoming ray if missed.
    pub direction: BlockDirection,
    /// The coordinates of the block that was hit, or the block containing the end position if missed.
    pub block_pos: BlockPos,
    /// True if no block or fluid was hit along the ray.
    pub is_miss: bool,
    /// True if the forward probe started inside the shape's occupied voxel.
    pub is_inside: bool,
}

impl BlockHitResult {
    #[must_use]
    pub const fn hit(
        location: Vector3<f64>,
        direction: BlockDirection,
        block_pos: BlockPos,
        is_inside: bool,
    ) -> Self {
        Self {
            location,
            direction,
            block_pos,
            is_miss: false,
            is_inside,
        }
    }

    #[must_use]
    pub const fn miss(
        location: Vector3<f64>,
        direction: BlockDirection,
        block_pos: BlockPos,
    ) -> Self {
        Self {
            location,
            direction,
            block_pos,
            is_miss: true,
            is_inside: false,
        }
    }

    #[inline]
    #[must_use]
    pub const fn is_miss(&self) -> bool {
        self.is_miss
    }

    #[inline]
    #[must_use]
    pub const fn is_hit(&self) -> bool {
        !self.is_miss
    }

    /// Returns the cursor position within the block `[0.0, 1.0]`, matching vanilla.
    #[must_use]
    pub fn cursor_pos(&self) -> Vector3<f32> {
        Vector3::new(
            (self.location.x - f64::from(self.block_pos.0.x)) as f32,
            (self.location.y - f64::from(self.block_pos.0.y)) as f32,
            (self.location.z - f64::from(self.block_pos.0.z)) as f32,
        )
    }

    /// Vanilla `withDirection`: returns a copy of this result with an overridden face direction.
    #[must_use]
    pub const fn with_direction(mut self, direction: BlockDirection) -> Self {
        self.direction = direction;
        self
    }
}

const INSIDE_PROBE_SCALE: f64 = 0.001;

// Vanilla's voxel membership includes the minimum face and excludes the maximum.
fn point_inside_aabb(point: Vector3<f64>, min: Vector3<f64>, max: Vector3<f64>) -> bool {
    point.x >= min.x
        && point.x < max.x
        && point.y >= min.y
        && point.y < max.y
        && point.z >= min.z
        && point.z < max.z
}

/// Intersects a ray segment from `from` to `to` with an AABB defined by `min` and `max`.
///
/// Returns `Some((t, hit_direction, hit_pos, is_inside))` where `t` is strictly between
/// `0.0` and `1.0`, or `None` if the ray does not intersect the box.
#[must_use]
pub fn intersects_aabb_with_hit(
    from: Vector3<f64>,
    to: Vector3<f64>,
    min: Vector3<f64>,
    max: Vector3<f64>,
) -> Option<(f64, BlockDirection, Vector3<f64>, bool)> {
    let dir = to.sub(&from);
    if dir.length_squared() < 1.0e-7 {
        return None;
    }

    // Vanilla probes slightly ahead so an origin on a face is inside only when entering it.
    let test_point = from + dir * INSIDE_PROBE_SCALE;
    if point_inside_aabb(test_point, min, max) {
        let direction = BlockDirection::get_nearest(-dir.x, -dir.y, -dir.z);
        return Some((INSIDE_PROBE_SCALE, direction, test_point, true));
    }

    intersects_aabb_face(from, dir, min, max)
}

#[expect(clippy::too_many_lines, reason = "mirrors vanilla AABB.getDirection")]
fn intersects_aabb_face(
    from: Vector3<f64>,
    dir: Vector3<f64>,
    min: Vector3<f64>,
    max: Vector3<f64>,
) -> Option<(f64, BlockDirection, Vector3<f64>, bool)> {
    const EPSILON: f64 = 1.0e-7;

    let mut scale = 1.0;
    let mut direction = None;

    if dir.x > EPSILON {
        direction = clip_point(
            &mut scale,
            direction,
            dir.x,
            dir.y,
            dir.z,
            min.x,
            from.x,
            from.y,
            from.z,
            min.y,
            max.y,
            min.z,
            max.z,
            BlockDirection::West,
        );
    } else if dir.x < -EPSILON {
        direction = clip_point(
            &mut scale,
            direction,
            dir.x,
            dir.y,
            dir.z,
            max.x,
            from.x,
            from.y,
            from.z,
            min.y,
            max.y,
            min.z,
            max.z,
            BlockDirection::East,
        );
    }

    if dir.y > EPSILON {
        direction = clip_point(
            &mut scale,
            direction,
            dir.y,
            dir.z,
            dir.x,
            min.y,
            from.y,
            from.z,
            from.x,
            min.z,
            max.z,
            min.x,
            max.x,
            BlockDirection::Down,
        );
    } else if dir.y < -EPSILON {
        direction = clip_point(
            &mut scale,
            direction,
            dir.y,
            dir.z,
            dir.x,
            max.y,
            from.y,
            from.z,
            from.x,
            min.z,
            max.z,
            min.x,
            max.x,
            BlockDirection::Up,
        );
    }

    if dir.z > EPSILON {
        direction = clip_point(
            &mut scale,
            direction,
            dir.z,
            dir.x,
            dir.y,
            min.z,
            from.z,
            from.x,
            from.y,
            min.x,
            max.x,
            min.y,
            max.y,
            BlockDirection::North,
        );
    } else if dir.z < -EPSILON {
        direction = clip_point(
            &mut scale,
            direction,
            dir.z,
            dir.x,
            dir.y,
            max.z,
            from.z,
            from.x,
            from.y,
            min.x,
            max.x,
            min.y,
            max.y,
            BlockDirection::South,
        );
    }

    let direction = direction?;
    let hit_pos = from + dir * scale;
    Some((scale, direction, hit_pos, false))
}

#[expect(clippy::too_many_arguments, reason = "mirrors vanilla AABB.clipPoint")]
fn clip_point(
    scale: &mut f64,
    current_direction: Option<BlockDirection>,
    axis_delta: f64,
    other_a_delta: f64,
    other_b_delta: f64,
    boundary: f64,
    from_axis: f64,
    from_other_a: f64,
    from_other_b: f64,
    min_other_a: f64,
    max_other_a: f64,
    min_other_b: f64,
    max_other_b: f64,
    direction: BlockDirection,
) -> Option<BlockDirection> {
    let candidate = (boundary - from_axis) / axis_delta;
    let other_a = from_other_a + candidate * other_a_delta;
    let other_b = from_other_b + candidate * other_b_delta;
    if 0.0 < candidate
        && candidate < *scale
        && min_other_a - 1.0e-7 < other_a
        && other_a < max_other_a + 1.0e-7
        && min_other_b - 1.0e-7 < other_b
        && other_b < max_other_b + 1.0e-7
    {
        *scale = candidate;
        Some(direction)
    } else {
        current_direction
    }
}

fn clip_block_shapes(
    shapes: impl Iterator<Item = BoundingBox>,
    _state: &BlockState,
    block_pos: &BlockPos,
    from: Vector3<f64>,
    to: Vector3<f64>,
) -> Option<(f64, BlockDirection, Vector3<f64>, bool)> {
    let mut shapes = shapes.peekable();
    shapes.peek()?;

    let dir = to.sub(&from);
    if dir.length_squared() < 1.0e-7 {
        return None;
    }
    let test_point = from + dir * INSIDE_PROBE_SCALE;
    let inside_direction = BlockDirection::get_nearest(-dir.x, -dir.y, -dir.z);
    let mut closest_hit: Option<(f64, BlockDirection, Vector3<f64>, bool)> = None;

    for shape in shapes {
        let world_min = shape.min.add(&block_pos.0.to_f64());
        let world_max = shape.max.add(&block_pos.0.to_f64());

        // Vanilla checks whether the probe occupies a full cell of the block's
        // discrete voxel shape. Extracted AABBs preserve those occupied cells,
        // including partial shapes such as slabs.
        if point_inside_aabb(test_point, world_min, world_max) {
            return Some((INSIDE_PROBE_SCALE, inside_direction, test_point, true));
        }

        if let Some((t, dir, hit_pos, is_inside)) =
            intersects_aabb_face(from, dir, world_min, world_max)
            && closest_hit
                .as_ref()
                .is_none_or(|(closest_t, _, _, _)| t < *closest_t)
        {
            closest_hit = Some((t, dir, hit_pos, is_inside));
        }
    }

    closest_hit
}

fn clip_fluid(
    state: &BlockState,
    block_pos: &BlockPos,
    from: Vector3<f64>,
    to: Vector3<f64>,
    fluid_mode: ClipFluid,
) -> Option<(f64, BlockDirection, Vector3<f64>, bool)> {
    let should_clip = match fluid_mode {
        ClipFluid::None => false,
        ClipFluid::SourceOnly => {
            state.is_waterlogged()
                || Fluid::from_state_id(state.id)
                    .is_some_and(|f| f.id == Fluid::WATER.id || f.id == Fluid::LAVA.id)
        }
        ClipFluid::Any => {
            state.is_waterlogged()
                || Fluid::from_state_id(state.id).is_some_and(|f| f != &Fluid::EMPTY)
        }
        ClipFluid::Water => {
            state.is_waterlogged()
                || Fluid::from_state_id(state.id).is_some_and(|f| f.matches_type(&Fluid::WATER))
        }
    };

    if !should_clip {
        return None;
    }

    let world_min = block_pos.0.to_f64();
    let world_max = world_min.add_raw(1.0, 1.0, 1.0);
    intersects_aabb_with_hit(from, to, world_min, world_max)
}

fn check_block(
    accessor: &(impl BlockAccessor + ?Sized),
    block_pos: &BlockPos,
    from: Vector3<f64>,
    to: Vector3<f64>,
    context: &ClipContext,
) -> Option<BlockHitResult> {
    let state = accessor.get_block_state(block_pos);

    let block_hit = match context.block {
        ClipBlock::Collider | ClipBlock::Visual => clip_block_shapes(
            state.get_block_collision_shapes_at(block_pos),
            state,
            block_pos,
            from,
            to,
        ),
        ClipBlock::Outline => clip_block_shapes(
            state.get_block_outline_shapes_at(block_pos),
            state,
            block_pos,
            from,
            to,
        ),
        ClipBlock::FallDamageResetting => {
            if Block::from_state_id(state.id)
                .has_tag(&pumpkin_data::tag::Block::MINECRAFT_FALL_DAMAGE_RESETTING)
            {
                let world_min = block_pos.0.to_f64();
                let world_max = world_min.add_raw(1.0, 1.0, 1.0);
                intersects_aabb_with_hit(from, to, world_min, world_max)
            } else {
                None
            }
        }
    };

    let fluid_hit = clip_fluid(state, block_pos, from, to, context.fluid);

    match (block_hit, fluid_hit) {
        (Some((bt, bdir, bpos, binside)), Some((ft, fdir, fpos, finside))) => {
            if bt <= ft {
                Some(BlockHitResult::hit(bpos, bdir, *block_pos, binside))
            } else {
                Some(BlockHitResult::hit(fpos, fdir, *block_pos, finside))
            }
        }
        (Some((_, bdir, bpos, binside)), None) => {
            Some(BlockHitResult::hit(bpos, bdir, *block_pos, binside))
        }
        (None, Some((_, fdir, fpos, finside))) => {
            Some(BlockHitResult::hit(fpos, fdir, *block_pos, finside))
        }
        (None, None) => None,
    }
}

/// Traces a ray segment through the block grid from `context.from` to `context.to`,
/// testing voxel shapes and fluid shapes according to `context`.
/// Matches vanilla `BlockGetter.clip(ClipContext)`.
pub fn clip(accessor: &(impl BlockAccessor + ?Sized), context: &ClipContext) -> BlockHitResult {
    let from = context.from;
    let to = context.to;
    traverse_blocks(from, to, |block| {
        check_block(accessor, block, from, to, context)
    })
    .unwrap_or_else(|| {
        let miss_vec = from.sub(&to);
        let miss_dir = if from == to {
            BlockDirection::Up
        } else {
            BlockDirection::get_nearest(miss_vec.x, miss_vec.y, miss_vec.z)
        };
        BlockHitResult::miss(to, miss_dir, BlockPos::floored_v(to))
    })
}

pub fn traverse_blocks<T>(
    from: Vector3<f64>,
    to: Vector3<f64>,
    mut visit: impl FnMut(&BlockPos) -> Option<T>,
) -> Option<T> {
    // A non-finite end never advances the traversal and would loop forever.
    if from == to
        || ![from.x, from.y, from.z, to.x, to.y, to.z]
            .iter()
            .all(|value| value.is_finite())
    {
        return None;
    }

    let adjust = -1.0e-7f64;
    let d_to = to.lerp(&from, adjust);
    let d_from = from.lerp(&to, adjust);

    let mut block = BlockPos::floored(d_from.x, d_from.y, d_from.z);

    if let Some(hit) = visit(&block) {
        return Some(hit);
    }

    let difference = d_to.sub(&d_from);
    let step = difference.sign();

    let delta = Vector3::new(
        if step.x == 0 {
            f64::MAX
        } else {
            f64::from(step.x) / difference.x
        },
        if step.y == 0 {
            f64::MAX
        } else {
            f64::from(step.y) / difference.y
        },
        if step.z == 0 {
            f64::MAX
        } else {
            f64::from(step.z) / difference.z
        },
    );

    let mut next = Vector3::new(
        delta.x
            * if step.x > 0 {
                1.0 - (d_from.x - d_from.x.floor())
            } else {
                d_from.x - d_from.x.floor()
            },
        delta.y
            * if step.y > 0 {
                1.0 - (d_from.y - d_from.y.floor())
            } else {
                d_from.y - d_from.y.floor()
            },
        delta.z
            * if step.z > 0 {
                1.0 - (d_from.z - d_from.z.floor())
            } else {
                d_from.z - d_from.z.floor()
            },
    );

    while next.x <= 1.0 || next.y <= 1.0 || next.z <= 1.0 {
        if next.x < next.y {
            if next.x < next.z {
                block.0.x += step.x;
                next.x += delta.x;
            } else {
                block.0.z += step.z;
                next.z += delta.z;
            }
        } else if next.y < next.z {
            block.0.y += step.y;
            next.y += delta.y;
        } else {
            block.0.z += step.z;
            next.z += delta.z;
        }

        if let Some(hit) = visit(&block) {
            return Some(hit);
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_data::BlockStateId;
    use rustc_hash::FxHashMap;

    struct TestWorld {
        blocks: FxHashMap<BlockPos, BlockStateId>,
    }

    impl TestWorld {
        fn new() -> Self {
            Self {
                blocks: FxHashMap::default(),
            }
        }

        fn set_block(&mut self, pos: BlockPos, block: &'static Block) {
            self.blocks.insert(pos, block.default_state.id);
        }
    }

    impl BlockAccessor for TestWorld {
        fn get_block(&self, position: &BlockPos) -> &'static Block {
            let state_id = self.get_block_state_id(position);
            Block::from_state_id(state_id)
        }

        fn get_block_state(&self, position: &BlockPos) -> &'static BlockState {
            self.get_block_state_id(position).to_state()
        }

        fn get_block_state_id(&self, position: &BlockPos) -> BlockStateId {
            self.blocks
                .get(position)
                .copied()
                .unwrap_or(Block::AIR.default_state.id)
        }

        fn get_block_and_state(
            &self,
            position: &BlockPos,
        ) -> (&'static Block, &'static BlockState) {
            let state_id = self.get_block_state_id(position);
            BlockState::from_id_with_block(state_id)
        }
    }

    #[test]
    fn ray_miss_in_air() {
        let world = TestWorld::new();
        let context = ClipContext::new(
            Vector3::new(0.5, 0.5, 0.5),
            Vector3::new(5.5, 0.5, 0.5),
            ClipBlock::Outline,
            ClipFluid::None,
        );
        let hit = world.clip(&context);
        assert!(hit.is_miss());
        assert!(!hit.is_hit());
        assert_eq!(hit.block_pos, BlockPos::new(5, 0, 0));
    }

    #[test]
    fn ray_hits_solid_block() {
        let mut world = TestWorld::new();
        world.set_block(BlockPos::new(3, 0, 0), &Block::STONE);

        let context = ClipContext::new(
            Vector3::new(0.5, 0.5, 0.5),
            Vector3::new(5.5, 0.5, 0.5),
            ClipBlock::Outline,
            ClipFluid::None,
        );
        let hit = world.clip(&context);
        assert!(hit.is_hit());
        assert!(!hit.is_miss());
        assert_eq!(hit.block_pos, BlockPos::new(3, 0, 0));
        assert_eq!(hit.direction, BlockDirection::West);
        assert!((hit.location.x - 3.0).abs() < 1e-5);
        assert!((hit.location.y - 0.5).abs() < 1e-5);
        assert!((hit.location.z - 0.5).abs() < 1e-5);
        assert!(!hit.is_inside);
    }

    #[test]
    fn ray_fluid_handling() {
        let mut world = TestWorld::new();
        world.set_block(BlockPos::new(3, 0, 0), &Block::WATER);

        // Fluid NONE should pass right through water
        let hit_none = world.clip(&ClipContext::new(
            Vector3::new(0.5, 0.5, 0.5),
            Vector3::new(5.5, 0.5, 0.5),
            ClipBlock::Outline,
            ClipFluid::None,
        ));
        assert!(hit_none.is_miss());

        // Fluid SOURCE_ONLY should hit water
        let hit_source = world.clip(&ClipContext::new(
            Vector3::new(0.5, 0.5, 0.5),
            Vector3::new(5.5, 0.5, 0.5),
            ClipBlock::Outline,
            ClipFluid::SourceOnly,
        ));
        assert!(hit_source.is_hit());
        assert_eq!(hit_source.block_pos, BlockPos::new(3, 0, 0));
        assert_eq!(hit_source.direction, BlockDirection::West);

        // Fluid ANY should hit water
        let hit_any = world.clip(&ClipContext::new(
            Vector3::new(0.5, 0.5, 0.5),
            Vector3::new(5.5, 0.5, 0.5),
            ClipBlock::Collider,
            ClipFluid::Any,
        ));
        assert!(hit_any.is_hit());
        assert_eq!(hit_any.block_pos, BlockPos::new(3, 0, 0));
    }

    #[test]
    fn ray_inside_block() {
        let mut world = TestWorld::new();
        world.set_block(BlockPos::new(0, 0, 0), &Block::STONE);

        let hit = world.clip(&ClipContext::new(
            Vector3::new(0.5, 0.5, 0.5),
            Vector3::new(0.5, 2.5, 0.5),
            ClipBlock::Collider,
            ClipFluid::None,
        ));
        assert!(hit.is_hit());
        assert!(hit.is_inside);
        assert_eq!(hit.block_pos, BlockPos::new(0, 0, 0));
    }

    #[test]
    fn ray_misses_block_at_exact_end_position() {
        let mut world = TestWorld::new();
        world.set_block(BlockPos::new(0, 0, 0), &Block::OBSIDIAN);

        let hit = world.clip(&ClipContext::new(
            Vector3::new(0.5, 2.0, 0.5),
            Vector3::new(0.5, 1.0, 0.5),
            ClipBlock::Collider,
            ClipFluid::None,
        ));
        assert!(hit.is_miss());
    }

    #[test]
    fn ray_leaving_block_at_boundary_is_not_inside() {
        let mut world = TestWorld::new();
        world.set_block(BlockPos::new(0, 0, 0), &Block::GRASS_BLOCK);

        let hit = world.clip(&ClipContext::new(
            Vector3::new(0.5, 1.0, 0.5),
            Vector3::new(0.5, 2.0, 0.5),
            ClipBlock::Collider,
            ClipFluid::None,
        ));
        assert!(hit.is_miss());
    }

    #[test]
    fn ray_starting_inside_partial_shape_is_inside() {
        let mut world = TestWorld::new();
        world.set_block(BlockPos::new(0, 0, 0), &Block::OAK_SLAB);

        let hit = world.clip(&ClipContext::new(
            Vector3::new(0.25, 0.25, 0.5),
            Vector3::new(0.75, 0.25, 0.5),
            ClipBlock::Collider,
            ClipFluid::None,
        ));
        assert!(hit.is_hit());
        assert!(hit.is_inside);
        assert!((hit.location.x - 0.2505).abs() < 1.0e-9);
        assert!((hit.location.y - 0.25).abs() < 1.0e-9);
    }

    #[test]
    fn ray_entering_block_at_boundary_is_inside() {
        let mut world = TestWorld::new();
        world.set_block(BlockPos::new(0, 0, 0), &Block::GRASS_BLOCK);

        let hit = world.clip(&ClipContext::new(
            Vector3::new(0.5, 1.0, 0.5),
            Vector3::new(0.5, 0.5, 0.5),
            ClipBlock::Collider,
            ClipFluid::None,
        ));
        assert!(hit.is_hit());
        assert!(hit.is_inside);
        assert!((hit.location.y - 0.9995).abs() < 1.0e-9);
    }

    #[test]
    fn ray_along_partial_shape_max_face_is_not_inside() {
        let mut world = TestWorld::new();
        world.set_block(BlockPos::new(0, 0, 0), &Block::OAK_SLAB);

        let hit = world.clip(&ClipContext::new(
            Vector3::new(0.25, 0.5, 0.5),
            Vector3::new(0.75, 0.5, 0.5),
            ClipBlock::Collider,
            ClipFluid::None,
        ));
        assert!(hit.is_miss());
    }

    #[test]
    fn ray_ending_inside_block_hits_before_endpoint() -> Result<(), Box<dyn std::error::Error>> {
        let hit = intersects_aabb_with_hit(
            Vector3::new(0.5, 2.0, 0.5),
            Vector3::new(0.5, 0.999, 0.5),
            Vector3::new(0.0, 0.0, 0.0),
            Vector3::new(1.0, 1.0, 1.0),
        );
        let (_, _, location, is_inside) = hit.ok_or("penetrating ray should hit")?;
        assert!(!is_inside);
        assert!((location.y - 1.0).abs() < 1.0e-9);
        Ok(())
    }

    #[test]
    fn short_ray_inside_block_is_ignored() {
        let mut world = TestWorld::new();
        world.set_block(BlockPos::new(0, 0, 0), &Block::STONE);

        let hit = world.clip(&ClipContext::new(
            Vector3::new(0.5, 0.5, 0.5),
            Vector3::new(0.5, 0.5001, 0.5),
            ClipBlock::Collider,
            ClipFluid::None,
        ));
        assert!(hit.is_miss());
    }

    #[test]
    fn full_voxel_inside_precedes_individual_face_hits() {
        let mut world = TestWorld::new();
        world.set_block(BlockPos::new(0, 0, 0), &Block::STONE);

        let hit = world.clip(&ClipContext::new(
            Vector3::new(-0.0005, 0.65, 0.5),
            Vector3::new(1.5, 0.65, 0.5),
            ClipBlock::Collider,
            ClipFluid::None,
        ));
        assert!(hit.is_hit());
        assert!(hit.is_inside);
        assert!((hit.location.x - 0.0010005).abs() < 1.0e-9);
    }

    #[test]
    fn visual_shapes_line_of_sight() {
        let mut world = TestWorld::new();
        let from = Vector3::new(0.5, 0.5, 0.5);
        let to = Vector3::new(5.5, 0.5, 0.5);

        // Clear line of sight in air
        let hit_air = world.clip(&ClipContext::new(
            from,
            to,
            ClipBlock::Visual,
            ClipFluid::None,
        ));
        assert!(hit_air.is_miss());

        // Blocked line of sight with stone
        world.set_block(BlockPos::new(2, 0, 0), &Block::STONE);
        let hit_stone = world.clip(&ClipContext::new(
            from,
            to,
            ClipBlock::Visual,
            ClipFluid::None,
        ));
        assert!(hit_stone.is_hit());
        assert_eq!(hit_stone.block_pos, BlockPos::new(2, 0, 0));
    }
}
