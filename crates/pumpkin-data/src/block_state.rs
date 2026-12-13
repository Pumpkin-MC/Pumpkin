use pumpkin_util::math::{boundingbox::BoundingBox, position::BlockPos, vector3::Vector3};

use crate::block_properties::{COLLISION_SHAPES, NoteblockInstrument, SOUND_TYPES};
use crate::blocks::SuffocationPredicate;
use crate::sound::Sound;
use crate::tag::{self, Taggable};
use crate::{Block, BlockDirection, BlockId};

/// Represents a specific state of a block, including its properties and physical behaviors.
///
/// A single `Block` (like a Hopper) can have multiple `BlockState`s (e.g., pointing North,
/// South, or being powered). This struct is optimized for high-speed lookups during
/// physics and lighting calculations.
#[derive(Debug)]
pub struct BlockState {
    /// The global palette ID used for network serialization and chunk storage.
    pub id: BlockStateId,
    /// Bit-flags representing boolean or enum properties (e.g., `waterlogged`, `lit`, `facing`).
    pub state_flags: u16,
    /// Cached flags for each of the 6 sides to speed up ambient occlusion and face culling.
    pub side_flags: u8,
    /// The note block instrument produced when this block is placed underneath one.
    pub instrument: NoteblockInstrument,
    /// The light level emitted by this block, ranging from 0 to 15.
    pub luminance: u8,
    /// Defines how the block reacts to being pushed or pulled by a piston.
    pub piston_behavior: PistonBehavior,
    /// Overrides the base block hardness for this specific state if necessary.
    pub hardness: f32,
    /// Indices into a global voxel-shape registry for physical entity collisions.
    pub collision_shapes: &'static [u16],
    /// Indices into a global voxel-shape registry for the selection highlight box.
    pub outline_shapes: &'static [u16],
    /// How much light is subtracted as it passes through this block (0 for transparent, 15 for opaque).
    pub opacity: u8,
    /// Index into [`SOUND_TYPES`], or `u8::MAX` for a silent state. See [`Self::get_sound_type`].
    pub sound_type: u8,
    /// The ID of the block entity associated with this state.
    /// Set to `u16::MAX` if the block does not hold NBT data.
    pub block_entity_type: u16,
}

/// Helper struct to ensure the validity of `BlockStateIds` parsed from external sources.
/// Every [`BlockStateId`] is guaranteed to correspond to a valid [`BlockState`].
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(transparent)]
pub struct BlockStateId(u16);

/// Vanilla `BlockSoundSet`: the sounds a block makes when broken, stepped on, placed, hit or fallen on.
#[derive(Debug)]
pub struct SoundType {
    /// The `block_sound_set` registry id, e.g. `minecraft:wood`. Empty for [`Self::EMPTY`].
    pub name: &'static str,
    pub volume: f32,
    pub pitch: f32,
    pub break_sound: Option<Sound>,
    pub step_sound: Option<Sound>,
    pub place_sound: Option<Sound>,
    pub hit_sound: Option<Sound>,
    pub fall_sound: Option<Sound>,
}

impl SoundType {
    pub const EMPTY: Self = Self {
        name: "",
        volume: 1.0,
        pitch: 1.0,
        break_sound: None,
        step_sound: None,
        place_sound: None,
        hit_sound: None,
        fall_sound: None,
    };
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum PistonBehavior {
    Normal,
    Destroy,
    Block,
    Ignore,
    PushOnly,
}

impl PartialEq<BlockStateId> for BlockState {
    fn eq(&self, other: &BlockStateId) -> bool {
        self.id == *other
    }
}

impl PartialEq<BlockState> for BlockStateId {
    fn eq(&self, other: &BlockState) -> bool {
        *self == other.id
    }
}

impl PartialEq for BlockState {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl Eq for BlockState {}

impl BlockState {
    /// Vanilla `BlockState.hasBlockEntity`.
    #[must_use]
    pub const fn has_block_entity(&self) -> bool {
        self.block_entity_type != u16::MAX
    }

    #[must_use]
    pub const fn is_air(&self) -> bool {
        self.state_flags & IS_AIR != 0
    }

    #[must_use]
    pub const fn burnable(&self) -> bool {
        self.state_flags & BURNABLE != 0
    }

    #[must_use]
    pub const fn tool_required(&self) -> bool {
        self.state_flags & TOOL_REQUIRED != 0
    }

    #[must_use]
    pub const fn sided_transparency(&self) -> bool {
        self.state_flags & SIDED_TRANSPARENCY != 0
    }

    #[must_use]
    pub const fn replaceable(&self) -> bool {
        self.state_flags & REPLACEABLE != 0
    }

    #[must_use]
    pub const fn is_liquid(&self) -> bool {
        self.state_flags & IS_LIQUID != 0
    }

    /// Returns the legacy value for whether a block is solid.
    #[must_use]
    pub const fn is_solid(&self) -> bool {
        self.state_flags & IS_SOLID != 0
    }

    #[must_use]
    pub const fn is_full_cube(&self) -> bool {
        self.state_flags & IS_FULL_CUBE != 0
    }

    /// Returns whether the block is solid.
    /// Solid blocks conduct redstone and block redstone wire.
    /// Non-solid blocks don't allow redstone wire on top to propagate their signal downwards in java.
    #[must_use]
    pub const fn is_solid_block(&self) -> bool {
        self.state_flags & IS_SOLID_BLOCK != 0
    }

    #[must_use]
    pub const fn has_random_ticks(&self) -> bool {
        self.state_flags & HAS_RANDOM_TICKS != 0
    }

    /// Returns whether this block state is a full opaque cube (`isSolidRender()` in Java).
    #[must_use]
    pub const fn is_solid_render(&self) -> bool {
        self.state_flags & IS_SOLID_RENDER != 0
    }

    /// Returns whether this block state can occlude other blocks (`canOcclude` in Java).
    #[must_use]
    pub const fn can_occlude(&self) -> bool {
        self.state_flags & CAN_OCCLUDE != 0
    }

    /// Returns whether this block produces an analog output signal for comparators (`hasAnalogOutputSignal()` in Java).
    #[must_use]
    pub const fn has_analog_output_signal(&self) -> bool {
        self.state_flags & HAS_ANALOG_OUTPUT_SIGNAL != 0
    }

    ///`isFaceSturdy()` in Java!
    #[must_use]
    pub const fn is_side_solid(&self, side: BlockDirection) -> bool {
        match side {
            BlockDirection::Down => self.side_flags & DOWN_SIDE_SOLID != 0,
            BlockDirection::Up => self.side_flags & UP_SIDE_SOLID != 0,
            BlockDirection::North => self.side_flags & NORTH_SIDE_SOLID != 0,
            BlockDirection::South => self.side_flags & SOUTH_SIDE_SOLID != 0,
            BlockDirection::West => self.side_flags & WEST_SIDE_SOLID != 0,
            BlockDirection::East => self.side_flags & EAST_SIDE_SOLID != 0,
        }
    }

    /// Checks if a face of this block provides center support (`isFaceSturdy(..., Direction, SupportType.CENTER)` in Java).
    /// Used for placing torches, levers, redstone components, lanterns, and wall fixtures.
    #[must_use]
    pub const fn is_center_solid(&self, side: BlockDirection) -> bool {
        if self.is_side_solid(side) {
            return true;
        }

        match side {
            BlockDirection::Down => self.side_flags & DOWN_CENTER_SOLID != 0,
            BlockDirection::Up => self.side_flags & UP_CENTER_SOLID != 0,
            _ => false,
        }
    }

    /// `isSuffocating()` in Java. Shulker boxes don't check whether their lid is open.
    #[must_use]
    pub fn is_suffocating(&self) -> bool {
        let block = self.id.to_block();
        match block.suffocation_predicate() {
            // Flag first: the tag check scans about 1000 IDs.
            SuffocationPredicate::Default => {
                self.is_full_cube() && block.has_tag(&tag::Block::MINECRAFT_CAUSES_SUFFOCATION)
            }
            SuffocationPredicate::Never => false,
            SuffocationPredicate::Always => true,
        }
    }

    /// Vanilla `BlockState.useShapeForLightOcclusion`.
    #[must_use]
    pub const fn use_shape_for_light_occlusion(&self) -> bool {
        self.state_flags & USE_SHAPE_FOR_LIGHT_OCCLUSION != 0
    }

    #[must_use]
    pub const fn is_waterlogged(&self) -> bool {
        self.state_flags & IS_WATERLOGGED != 0
    }

    /// Produce a new state identical to `self` except the waterlogged property
    /// is set to `value`. If the block type does not support waterlogging or
    /// the state already had waterlogged set to `value`, `None` is returned.
    #[must_use]
    pub fn set_waterlogged(&self, value: bool) -> Option<&'static BlockState> {
        self.id
            .to_block()
            .set_waterlogged(self.id, value)
            .map(BlockStateId::to_state)
    }

    #[must_use]
    pub fn get_sound_type(&self) -> &'static SoundType {
        SOUND_TYPES
            .get(self.sound_type as usize)
            .unwrap_or(&SoundType::EMPTY)
    }

    /// Whether the collision shape covers a complete block face, vanilla `Block.isFaceFull`.
    pub fn is_collision_face_full(&self, face: BlockDirection) -> bool {
        self.is_full_cube()
            || Self::collision_shape_is_face_full(self.get_block_collision_shapes(), face)
    }

    /// Checks a collision shape's face, including entity-dependent shapes.
    pub fn collision_shape_is_face_full(
        shapes: impl Iterator<Item = BoundingBox>,
        face: BlockDirection,
    ) -> bool {
        use pumpkin_util::math::vector3::Axis;
        let axis: Axis = face.to_axis().into();
        let [first, second] = Axis::excluding(axis);
        let positive = face.to_offset().get_axis(axis) > 0;
        let mut boxes = Vec::new();
        let mut xs = vec![0.0, 1.0];
        let mut zs = vec![0.0, 1.0];
        for shape in shapes {
            if (positive && (shape.min.get_axis(axis) >= 1.0 || shape.max.get_axis(axis) < 1.0))
                || (!positive
                    && (shape.max.get_axis(axis) <= 0.0 || shape.min.get_axis(axis) > 0.0))
            {
                continue;
            }
            let (x0, x1) = (
                shape.min.get_axis(first).max(0.0),
                shape.max.get_axis(first).min(1.0),
            );
            let (z0, z1) = (
                shape.min.get_axis(second).max(0.0),
                shape.max.get_axis(second).min(1.0),
            );
            if x0 < x1 && z0 < z1 {
                xs.push(x0);
                xs.push(x1);
                zs.push(z0);
                zs.push(z1);
                boxes.push((x0, x1, z0, z1));
            }
        }
        if boxes.is_empty() {
            return false;
        }
        xs.sort_by(f64::total_cmp);
        zs.sort_by(f64::total_cmp);
        xs.dedup();
        zs.dedup();
        xs.windows(2).all(|xw| {
            zs.windows(2).all(|zw| {
                boxes.iter().any(|&(x0, x1, z0, z1)| {
                    x0 <= xw[0] && xw[1] <= x1 && z0 <= zw[0] && zw[1] <= z1
                })
            })
        })
    }

    pub fn get_block_collision_shapes(&self) -> impl Iterator<Item = BoundingBox> + '_ {
        self.collision_shapes
            .iter()
            .map(|&id| COLLISION_SHAPES[id as usize])
    }

    /// Returns block-local collision shapes with vanilla's coordinate-derived offset applied.
    pub fn get_block_collision_shapes_at(
        &self,
        pos: &BlockPos,
    ) -> impl Iterator<Item = BoundingBox> + '_ {
        let offset = Block::from_state_id(self.id).shape_offset_delta(pos);
        self.get_block_collision_shapes()
            .map(move |shape| shape.shift(offset))
    }

    pub fn get_block_visual_shapes_at(&self, pos: &BlockPos) -> impl Iterator<Item = BoundingBox> {
        let offset = Block::from_state_id(self.id).shape_offset_delta(pos);
        self.visual_shapes()
            .iter()
            .map(move |&id| COLLISION_SHAPES[id as usize].shift(offset))
    }

    pub fn get_block_outline_shapes(&self) -> impl Iterator<Item = BoundingBox> + '_ {
        let base_shapes = self
            .outline_shapes
            .iter()
            .map(|&id| COLLISION_SHAPES[id as usize]);

        let water_shape = self
            .is_waterlogged()
            .then(|| BoundingBox::new(Vector3::new(0.0, 0.0, 0.0), Vector3::new(1.0, 0.875, 1.0)));

        base_shapes.chain(water_shape)
    }

    /// Returns block-local outline shapes with vanilla's coordinate-derived offset applied.
    pub fn get_block_outline_shapes_at(
        &self,
        pos: &BlockPos,
    ) -> impl Iterator<Item = BoundingBox> + '_ {
        let offset = Block::from_state_id(self.id).shape_offset_delta(pos);
        let base_shapes = self
            .outline_shapes
            .iter()
            .map(move |&id| COLLISION_SHAPES[id as usize].shift(offset));

        let water_shape = self
            .is_waterlogged()
            .then(|| BoundingBox::new(Vector3::new(0.0, 0.0, 0.0), Vector3::new(1.0, 0.875, 1.0)));

        base_shapes.chain(water_shape)
    }

    #[must_use]
    pub fn rotate(&self, rotation: crate::block_rotation::Rotation) -> &'static Self {
        Block::from_state_id(self.id).rotate(self.id, rotation)
    }

    #[must_use]
    pub fn mirror(&self, mirror: crate::block_rotation::Mirror) -> &'static Self {
        Block::from_state_id(self.id).mirror(self.id, mirror)
    }
}

impl BlockStateId {
    // depends on generated impl:
    // pub(crate) const STATE_COUNT: u16;

    /// The total count of all registered block states.
    pub const COUNT: u16 = Self::STATE_COUNT;

    // SAFETY: There must never be a BlockStateId where self.0 >= BlockStateId::STATE_COUNT

    #[inline]
    #[must_use]
    pub const fn new(inner: u16) -> Option<Self> {
        if inner < Self::STATE_COUNT {
            return Some(Self(inner));
        }
        None
    }

    /// # Safety
    /// `inner < STATE_COUNT`.
    #[inline]
    #[must_use]
    pub(crate) const unsafe fn new_unchecked(inner: u16) -> Self {
        Self(inner)
    }

    #[inline]
    #[must_use]
    pub const fn new_or_air(inner: u16) -> Self {
        if inner < Self::STATE_COUNT {
            return Self(inner);
        }
        Self::AIR
    }

    #[inline(always)]
    #[must_use]
    pub const fn as_u16(self) -> u16 {
        self.0
    }

    #[inline]
    #[must_use]
    pub const fn to_state(self) -> &'static BlockState {
        BlockState::from_id(self)
    }

    #[inline]
    #[must_use]
    pub const fn to_block_id(self) -> BlockId {
        BlockId::from_state_id(self)
    }

    #[inline]
    #[must_use]
    pub const fn to_block(self) -> &'static Block {
        Block::from_state_id(self)
    }

    #[inline]
    #[must_use]
    pub const fn is_solid_render(self) -> bool {
        self.to_state().is_solid_render()
    }

    #[inline]
    #[must_use]
    pub const fn can_occlude(self) -> bool {
        self.to_state().can_occlude()
    }

    #[inline]
    #[must_use]
    pub const fn has_analog_output_signal(self) -> bool {
        self.to_state().has_analog_output_signal()
    }

    #[inline]
    #[must_use]
    pub const fn is_waterlogged(self) -> bool {
        self.to_state().is_waterlogged()
    }

    #[inline]
    #[must_use]
    pub const fn is_side_solid(self, side: BlockDirection) -> bool {
        self.to_state().is_side_solid(side)
    }

    #[inline]
    #[must_use]
    pub const fn is_center_solid(self, side: BlockDirection) -> bool {
        self.to_state().is_center_solid(side)
    }

    #[inline]
    #[must_use]
    pub fn rotate(self, rotation: crate::block_rotation::Rotation) -> &'static BlockState {
        Block::from_state_id(self).rotate(self, rotation)
    }

    #[inline]
    #[must_use]
    pub fn mirror(self, mirror: crate::block_rotation::Mirror) -> &'static BlockState {
        Block::from_state_id(self).mirror(self, mirror)
    }
}

impl Default for BlockStateId {
    #[inline]
    fn default() -> Self {
        Self::AIR
    }
}

impl std::fmt::Display for BlockStateId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "BlockStateId({} = \"{}\")",
            self.0,
            Block::from_state_id(*self).name
        )
    }
}

//This is the Layout of state_props in the right order
// state_flags
const IS_AIR: u16 = 1 << 0;
const BURNABLE: u16 = 1 << 1;
const TOOL_REQUIRED: u16 = 1 << 2;
const SIDED_TRANSPARENCY: u16 = 1 << 3;
const REPLACEABLE: u16 = 1 << 4;
const IS_LIQUID: u16 = 1 << 5;
const IS_SOLID: u16 = 1 << 6;
const IS_FULL_CUBE: u16 = 1 << 7;
const IS_SOLID_BLOCK: u16 = 1 << 8;
const HAS_RANDOM_TICKS: u16 = 1 << 9;
const IS_SOLID_RENDER: u16 = 1 << 10;
const CAN_OCCLUDE: u16 = 1 << 11;
const HAS_ANALOG_OUTPUT_SIGNAL: u16 = 1 << 12;
const USE_SHAPE_FOR_LIGHT_OCCLUSION: u16 = 1 << 13;
// codegen flag
const IS_WATERLOGGED: u16 = 1 << 14;

// side_flags
const DOWN_SIDE_SOLID: u8 = 1 << 0;
const UP_SIDE_SOLID: u8 = 1 << 1;
const NORTH_SIDE_SOLID: u8 = 1 << 2;
const SOUTH_SIDE_SOLID: u8 = 1 << 3;
const WEST_SIDE_SOLID: u8 = 1 << 4;
const EAST_SIDE_SOLID: u8 = 1 << 5;
const DOWN_CENTER_SOLID: u8 = 1 << 6;
const UP_CENTER_SOLID: u8 = 1 << 7;

#[cfg(test)]
mod tests {
    use super::{BlockState, BlockStateId};
    use crate::{Block, BlockId};
    use pumpkin_util::math::position::BlockPos;

    #[test]
    fn collision_faces_require_inside_coverage_including_multipart_shapes() {
        use crate::BlockDirection;
        use pumpkin_util::math::boundingbox::BoundingBox;

        let floating = BoundingBox::new_array([0.0, 1.125, 0.0], [1.0, 1.25, 1.0]);
        let outside = BoundingBox::new_array([0.0, 1.0, 0.0], [1.0, 1.25, 1.0]);
        assert!(!BlockState::collision_shape_is_face_full(
            [floating, outside].into_iter(),
            BlockDirection::Up,
        ));
        let below = BoundingBox::new_array([0.0, -0.25, 0.0], [1.0, 0.0, 1.0]);
        assert!(!BlockState::collision_shape_is_face_full(
            std::iter::once(below),
            BlockDirection::Down,
        ));
        let left = BoundingBox::new_array([0.0, 0.0, 0.0], [0.5, 1.0, 1.0]);
        let right = BoundingBox::new_array([0.5, 0.0, 0.0], [1.0, 1.0, 1.0]);
        for face in [BlockDirection::Up, BlockDirection::Down] {
            assert!(!BlockState::collision_shape_is_face_full(
                std::iter::once(left),
                face,
            ));
            assert!(BlockState::collision_shape_is_face_full(
                [left, right].into_iter(),
                face,
            ));
        }
    }

    fn assert_close(actual: f64, expected: f64) {
        assert!((actual - expected).abs() < 1.0e-6, "{actual} != {expected}");
    }

    #[test]
    fn waterlogged_flag_matches_properties() {
        for raw in 0..BlockStateId::STATE_COUNT {
            let id = BlockStateId::new(raw).unwrap();
            let by_props = Block::from_state_id(id)
                .properties(id)
                .is_some_and(|props| {
                    props
                        .to_props()
                        .contains(&crate::Property::Waterlogged(true))
                });
            assert_eq!(id.is_waterlogged(), by_props, "{id:?}");
        }
    }

    #[test]
    fn block_lookups_share_one_copy() {
        let stone = Block::from_id(BlockId::STONE);
        assert!(std::ptr::eq(
            stone,
            Block::from_name("minecraft:stone").unwrap()
        ));
        assert!(std::ptr::eq(
            stone,
            Block::from_item_id(stone.item_id).unwrap()
        ));
        let state = BlockState::from_id(stone.default_state.id);
        assert!(std::ptr::eq(state, stone.default_state));
        assert!(std::ptr::eq(state, &stone.states[0]));

        // default is `snowy=false`, the second state
        let grass = &Block::GRASS_BLOCK;
        assert!(std::ptr::eq(grass.default_state, &grass.states[1]));
    }

    #[test]
    fn property_slots_match_generated_properties() {
        for raw in 0..BlockStateId::STATE_COUNT {
            let id = BlockStateId::new(raw).unwrap();
            let block = Block::from_state_id(id);
            let decode = |id| {
                block
                    .properties(id)
                    .map(|props| props.to_props())
                    .unwrap_or_default()
            };
            let expected = decode(id);
            assert_eq!(
                block.property_values(id).collect::<Vec<_>>(),
                expected,
                "{id}"
            );
            assert_eq!(
                block.state_from_properties(&expected).map(|s| s.id),
                Some(id),
                "{id}"
            );
            for (slot, value) in block.property_slots.iter().zip(&expected) {
                assert_eq!(block.get_property(id, slot.key), Some(*value), "{id}");
                for &other in slot.values {
                    let changed = block.with_property(id, other).unwrap();
                    let mut props = expected.clone();
                    *props.iter_mut().find(|p| p.key() == slot.key).unwrap() = other;
                    assert_eq!(decode(changed), props, "{id} -> {other:?}");
                }
            }
        }
    }

    #[test]
    fn bamboo_collision_shape_uses_its_world_position() {
        let state = Block::BAMBOO.default_state;
        let origin_shape = state
            .get_block_collision_shapes_at(&BlockPos::new(0, 64, 0))
            .next()
            .unwrap();
        let shifted_shape = state
            .get_block_collision_shapes_at(&BlockPos::new(-18, 64, -7))
            .next()
            .unwrap();

        assert_close(origin_shape.min.x, 0.15625);
        assert_close(origin_shape.max.x, 0.34375);
        assert_close(shifted_shape.min.x, 0.65625);
        assert_close(shifted_shape.max.x, 0.84375);
        assert_close(shifted_shape.min.z, 0.65625);
        assert_close(shifted_shape.max.z, 0.84375);
    }
}
