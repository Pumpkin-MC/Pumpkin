//! Sculk-vein spreading across surfaces (multiface growth).

use pumpkin_data::Block;
use pumpkin_data::BlockDirection;
use pumpkin_data::BlockId;
use pumpkin_data::BlockState;
use pumpkin_data::BlockStateId;
use pumpkin_data::block_properties::GlowLichenLikeProperties;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::random::RandomGenerator;
use pumpkin_util::random::RandomImpl;

use super::SculkLevel;
use super::SpreadResult;
use super::is_sculk_replaceable;
use crate::generation::proto_chunk::{GenerationCache, ProtoChunk};

/// The three multiface spread positions.
#[derive(Debug, Clone, Copy)]
pub enum SpreadType {
    /// Place at the same position, facing `spread_direction`.
    SamePosition,
    /// Place at the neighbour in `spread_direction`, facing `from_face`.
    SamePlane,
    /// Wrap around: place at neighbour + `from_face`, facing opposite.
    WrapAround,
}

impl SpreadType {
    /// Computes the target position and the face the new vein should have.
    #[must_use]
    pub fn spread_pos(
        self,
        pos: BlockPos,
        spread_direction: BlockDirection,
        from_face: BlockDirection,
    ) -> (BlockPos, BlockDirection) {
        match self {
            Self::SamePosition => (pos, spread_direction),
            Self::SamePlane => (pos.offset(spread_direction.to_offset()), from_face),
            Self::WrapAround => (
                pos.offset(spread_direction.to_offset())
                    .offset(from_face.to_offset()),
                spread_direction.opposite(),
            ),
        }
    }
}

/// Order in which spread positions are attempted.
pub const DEFAULT_SPREAD_ORDER: [SpreadType; 3] = [
    SpreadType::SamePosition,
    SpreadType::SamePlane,
    SpreadType::WrapAround,
];

/// Rules for sculk-vein spreading across block faces.
pub struct VeinRules;

impl VeinRules {
    // Partial chunks already persist custom data across unload and resume.
    /// Packed positions awaiting generation finalization in their owning chunk.
    pub const PENDING_VEINS: &str = "pumpkin:sculk_vein_postprocessing";

    pub(super) fn mark_for_postprocessing(chunk: &mut ProtoChunk, pos: BlockPos) {
        match chunk.custom_data.child_tags.get_mut(Self::PENDING_VEINS) {
            Some(NbtTag::LongArray(positions)) => {
                // MultifaceSpreader marks each placed face. A later visit can see new outlets.
                positions.push(pos.as_long());
            }
            _ => chunk
                .custom_data
                .put(Self::PENDING_VEINS, NbtTag::LongArray(vec![pos.as_long()])),
        }
    }

    /// Discharge can leave a source behind, then the spreader can grow
    /// a waterlogged sensor or shrieker in that same marked position.
    #[must_use]
    pub fn needs_water_tick(state: BlockStateId) -> bool {
        state == Block::WATER.default_state.id
            || (state.is_waterlogged()
                && matches!(
                    state.to_block_id(),
                    BlockId::SCULK_VEIN | BlockId::SCULK_SENSOR | BlockId::SCULK_SHRIEKER
                ))
    }

    pub(crate) fn postprocess(cache: &mut impl GenerationCache) {
        let center = cache.get_center_chunk_mut();
        let Some(NbtTag::LongArray(mut positions)) =
            center.custom_data.child_tags.remove(Self::PENDING_VEINS)
        else {
            return;
        };
        // Preserve placement order within each section for adjacent wet veins.
        positions.sort_by_key(|&packed| BlockPos::from_i64(packed).0.y >> 4);
        for packed in positions {
            let pos = BlockPos::from_i64(packed);
            if !cache.get_center_chunk().contains_feature_position(pos) {
                continue;
            }
            let Some(state) = cache.sculk_get(pos) else {
                continue;
            };
            if Self::needs_water_tick(state) {
                // Water must tick before shape updates. Keep the mark until the
                // live world can run the fluid and lighting engines.
                Self::mark_for_postprocessing(cache.get_center_chunk_mut(), pos);
                continue;
            }
            if state.to_block_id() != BlockId::SCULK_VEIN {
                continue;
            }
            let updated =
                Self::supported_state(state, |face| Self::can_attach_to(cache, pos, face));
            if updated != state {
                cache.sculk_set(pos, updated.to_state());
            }
        }
    }

    /// Recompute only existing attachments, preserving waterlogging on surviving faces.
    #[must_use]
    pub fn supported_state(
        state: BlockStateId,
        supported: impl Fn(BlockDirection) -> bool,
    ) -> BlockStateId {
        let mut updated = state;
        for face in BlockDirection::all() {
            if Self::has_face(state, face) && !supported(face) {
                updated = Self::with_face(updated, face, false);
            }
        }
        if Self::has_any_face(updated) {
            updated
        } else {
            BlockStateId::AIR
        }
    }

    /// Attempts to place sculk at a support block adjacent to `pos`.
    pub fn attempt_place_sculk(
        level: &mut dyn SculkLevel,
        pos: BlockPos,
        random: &mut RandomGenerator,
        replaceable: impl Fn(BlockId) -> bool,
    ) -> bool {
        let Some(state) = level.sculk_get(pos) else {
            return false;
        };

        // Try the support directions in shuffled order.
        let mut support_order = BlockDirection::all();
        for i in (1..support_order.len()).rev() {
            let j = random.next_bounded_i32((i + 1) as i32) as usize;
            support_order.swap(i, j);
        }

        for support in support_order {
            if !Self::has_face(state, support) {
                continue;
            }
            let support_pos = pos.offset(support.to_offset());
            let Some(support_state) = level.sculk_get(support_pos) else {
                continue;
            };
            let support_id = support_state.to_block_id();
            if !replaceable(support_id) {
                continue;
            }
            match level.sculk_spread(support_pos, Block::SCULK.default_state, &|level| {
                level.sculk_get(pos) == Some(state)
            }) {
                SpreadResult::Rejected if level.sculk_get(pos) == Some(state) => continue,
                SpreadResult::Rejected => return false,
                SpreadResult::Replaced => return true,
                SpreadResult::Placed => {}
            }
            level.sculk_spread_sound(support_pos);
            // Spread veins from the new sculk block first, then discharge
            // the surrounding veins.
            Self::spread_all(level, support_pos);
            // Then discharge the surrounding veins.
            let skip = support.opposite();
            for vein_dir in BlockDirection::all() {
                if vein_dir == skip {
                    continue;
                }
                let vein_pos = support_pos.offset(vein_dir.to_offset());
                if let Some(vs) = level.sculk_get(vein_pos)
                    && vs.to_block_id() == BlockId::SCULK_VEIN
                {
                    Self::on_discharged(level, vein_pos);
                }
            }
            return true;
        }
        false
    }

    /// Default vein-spreading behaviour for a cursor position.
    pub fn attempt_spread_vein(
        level: &mut dyn SculkLevel,
        pos: BlockPos,
        state: Option<BlockStateId>,
        faces: Option<u8>,
    ) -> bool {
        match faces {
            // Without facings only same-position spreading applies.
            None => Self::spread_same_space(level, pos),
            // With an empty face set the full multiface spread order
            // applies.
            Some(0) => Self::spread_all(level, pos),
            // With faces set, regrow the vein, gated on the block being
            // air or holding water.
            Some(faces_bits) => {
                let Some(existing) = state.or_else(|| level.sculk_get(pos)) else {
                    return false;
                };
                if !Self::state_is_air_or_water(level, existing, pos) {
                    return false;
                }
                let faces: Vec<BlockDirection> = BlockDirection::all()
                    .into_iter()
                    .filter(|dir| faces_bits & (1 << dir.to_index()) != 0)
                    .collect();
                Self::regrow(level, pos, &faces)
            }
        }
    }

    /// Regrows vein faces attachable at `pos`.
    pub fn regrow(level: &mut dyn SculkLevel, pos: BlockPos, faces: &[BlockDirection]) -> bool {
        let mut has_any = false;
        // Always start from a fresh sculk_vein default state,
        // discarding any stale face properties of a previous state.
        let mut new_state = Block::SCULK_VEIN.default_state.id;
        for face in faces {
            if Self::can_attach_to(level, pos, *face) {
                new_state = Self::with_face(new_state, *face, true);
                has_any = true;
            }
        }
        if !has_any {
            return false;
        }
        // Preserve waterlogging from the existing block's fluid state.
        if level.sculk_is_water_source(pos) {
            new_state = Self::with_waterlogged(new_state, true);
        }
        level.sculk_spread(pos, new_state.to_state(), &|level| {
            Self::supported_state(new_state, |face| Self::can_attach_to(level, pos, face))
                == new_state
        }) == SpreadResult::Placed
    }

    /// Checks whether the vein has a replaceable substrate to grow on.
    pub fn has_substrate_access(
        level: &dyn SculkLevel,
        state: BlockStateId,
        pos: BlockPos,
    ) -> bool {
        if state.to_block_id() != BlockId::SCULK_VEIN {
            return false;
        }
        BlockDirection::all().into_iter().any(|dir| {
            if !Self::has_face(state, dir) {
                return false;
            }
            let neighbour = pos.offset(dir.to_offset());
            level
                .sculk_get(neighbour)
                .is_some_and(|s| is_sculk_replaceable(s.to_block_id()))
        })
    }

    /// Removes vein faces left unsupported when charge runs out.
    pub fn on_discharged(level: &mut dyn SculkLevel, pos: BlockPos) {
        let Some(state) = level.sculk_get(pos) else {
            return;
        };
        if state.to_block_id() != BlockId::SCULK_VEIN {
            return;
        }
        let mut new_state = state;
        // Remove faces whose neighbour became sculk, preserving faces
        // attached to non-sculk supports.
        for dir in BlockDirection::all() {
            if Self::has_face(new_state, dir) {
                let neighbour = pos.offset(dir.to_offset());
                let is_sculk = level
                    .sculk_get(neighbour)
                    .is_some_and(|ns| ns.to_block_id() == BlockId::SCULK);
                if is_sculk {
                    new_state = Self::with_face(new_state, dir, false);
                }
            }
        }
        // If no faces remain, replace with air (or water).
        if !Self::has_any_face(new_state) {
            new_state = if level.sculk_is_water(pos) {
                Block::WATER.default_state.id
            } else {
                Block::AIR.default_state.id
            };
        }
        level.sculk_set(pos, new_state.to_state());
    }

    /// Spreads from all faces of the source.
    pub fn spread_all(level: &mut dyn SculkLevel, pos: BlockPos) -> bool {
        Self::spread_with_types(level, pos, &DEFAULT_SPREAD_ORDER)
    }

    /// Same-position spreads only.
    fn spread_same_space(level: &mut dyn SculkLevel, pos: BlockPos) -> bool {
        Self::spread_with_types(level, pos, &[SpreadType::SamePosition])
    }

    fn spread_with_types(
        level: &mut dyn SculkLevel,
        pos: BlockPos,
        spread_types: &[SpreadType],
    ) -> bool {
        // The source state is captured once and reused for every face:
        // faces added at `pos` during the call must not become new
        // sources within the same call.
        let Some(source_state) = level.sculk_get(pos) else {
            return false;
        };
        let mut any = false;
        for face in BlockDirection::all() {
            if Self::can_spread_from_face(source_state, face)
                && Self::spread_from_face(level, pos, source_state, face, spread_types)
            {
                any = true;
            }
        }
        any
    }

    fn can_spread_from_face(state: BlockStateId, face: BlockDirection) -> bool {
        let id = state.to_block_id();
        // Must have the face or be a non-vein block.
        if id == BlockId::SCULK_VEIN {
            Self::has_face(state, face)
        } else {
            true
        }
    }

    fn spread_from_face(
        level: &mut dyn SculkLevel,
        pos: BlockPos,
        source_state: BlockStateId,
        from_face: BlockDirection,
        spread_types: &[SpreadType],
    ) -> bool {
        // Iterate directions in the outer loop and spread types in the
        // inner loop, placing at most one vein per (face, direction) pair.
        let source_id = source_state.to_block_id();
        let is_vein = source_id == BlockId::SCULK_VEIN;
        let mut any = false;

        for spread_dir in BlockDirection::all() {
            if spread_dir.to_axis() == from_face.to_axis() {
                continue;
            }
            // For sculk-vein sources, the spread direction must not
            // already have a face set.
            if is_vein && Self::has_face(source_state, spread_dir) {
                continue;
            }
            for spread_type in spread_types {
                let (target_pos, target_face) = spread_type.spread_pos(pos, spread_dir, from_face);
                if Self::can_spread_into(level, pos, target_pos, target_face) {
                    let Some(placed) = Self::get_state_for_placement(
                        level,
                        target_pos,
                        target_face,
                        level.sculk_get(target_pos),
                    ) else {
                        continue;
                    };
                    match level.sculk_spread(target_pos, placed, &|level| {
                        Self::can_spread_into(level, pos, target_pos, target_face)
                            && Self::can_attach_to(level, target_pos, target_face)
                            && level.sculk_get(pos).is_some_and(|source| {
                                if is_vein {
                                    Self::has_face(source, from_face)
                                } else {
                                    // A same-position spread may have turned air or water into a vein.
                                    source == source_state
                                        || (Self::can_replace(source_state)
                                            && source.to_block_id() == BlockId::SCULK_VEIN)
                                }
                            })
                    }) {
                        SpreadResult::Rejected => {}
                        SpreadResult::Replaced => break,
                        SpreadResult::Placed => {
                            level.sculk_mark_vein(target_pos);
                            any = true;
                            break;
                        }
                    }
                }
            }
        }
        any
    }

    /// Checks whether a vein may spread into the target position.
    fn can_spread_into(
        level: &dyn SculkLevel,
        source_pos: BlockPos,
        placement_pos: BlockPos,
        placement_face: BlockDirection,
    ) -> bool {
        let Some(existing) = level.sculk_get(placement_pos) else {
            return false;
        };
        let existing_id = existing.to_block_id();
        // Reject when the support block behind the placement face is
        // sculk, sculk_catalyst or a moving piston.
        let against_pos = placement_pos.offset(placement_face.to_offset());
        if let Some(against) = level.sculk_get(against_pos) {
            let against_id = against.to_block_id();
            if against_id == BlockId::SCULK
                || against_id == BlockId::SCULK_CATALYST
                || against_id == BlockId::MOVING_PISTON
            {
                return false;
            }
        }
        // Manhattan distance 2 check.
        let manhattan = (placement_pos.0.x - source_pos.0.x).abs()
            + (placement_pos.0.y - source_pos.0.y).abs()
            + (placement_pos.0.z - source_pos.0.z).abs();
        if manhattan == 2 {
            let neighbor_pos = source_pos.offset(placement_face.opposite().to_offset());
            if level.sculk_is_face_sturdy(neighbor_pos, placement_face) {
                return false;
            }
        }
        // Fire check.
        if existing_id.has_tag(pumpkin_data::tag::Block::MINECRAFT_FIRE) {
            return false;
        }
        // A waterlogged vein can gain another face without losing the source.
        if existing.to_state().is_liquid() && !level.sculk_is_water_source(placement_pos) {
            return false;
        }
        Self::can_replace(existing)
    }

    const fn can_replace(state: BlockStateId) -> bool {
        // Water passes the source check above but is not flagged as replaceable.
        state.to_state().replaceable()
            || matches!(
                state.to_block_id(),
                BlockId::AIR | BlockId::SCULK_VEIN | BlockId::WATER
            )
    }

    fn get_state_for_placement(
        level: &dyn SculkLevel,
        placement_pos: BlockPos,
        face: BlockDirection,
        old_state: Option<BlockStateId>,
    ) -> Option<&'static BlockState> {
        if !Self::can_attach_to(level, placement_pos, face) {
            return None;
        }
        if let Some(old) = old_state
            && old.to_block_id() == BlockId::SCULK_VEIN
            && Self::has_face(old, face)
        {
            return None;
        }
        // Determine base state: if already sculk_vein, extend it;
        // otherwise start from a fresh sculk_vein default state.
        let mut base = old_state.map_or(Block::SCULK_VEIN.default_state.id, |s| {
            if s.to_block_id() == BlockId::SCULK_VEIN {
                s
            } else {
                Block::SCULK_VEIN.default_state.id
            }
        });
        base = Self::with_face(base, face, true);
        if level.sculk_is_water_source(placement_pos) {
            base = Self::with_waterlogged(base, true);
        }
        Some(base.to_state())
    }

    fn can_attach_to(level: &dyn SculkLevel, pos: BlockPos, face: BlockDirection) -> bool {
        let neighbor = pos.offset(face.to_offset());
        level
            .sculk_get(neighbor)
            .is_some_and(|id| Self::supports_face(id.to_state(), face))
            && !level.sculk_is_open_shulker_box_side(neighbor, face.opposite())
    }

    #[must_use]
    pub fn supports_face(neighbor: &BlockState, face: BlockDirection) -> bool {
        let support = face.opposite();
        neighbor.is_side_solid(support) || neighbor.is_collision_face_full(support)
    }

    /// Gate before regrowing: the state must be air or hold water.
    fn state_is_air_or_water(level: &dyn SculkLevel, state: BlockStateId, pos: BlockPos) -> bool {
        state.to_state().is_air() || level.sculk_is_water_source(pos)
    }

    /// Returns whether `state` has the given face bit set.
    #[must_use]
    pub fn has_face(state: BlockStateId, face: BlockDirection) -> bool {
        if state.to_block_id() != BlockId::SCULK_VEIN {
            return false;
        }
        let props = GlowLichenLikeProperties::from_state_id(state);
        match face {
            BlockDirection::Down => props.r#down,
            BlockDirection::Up => props.r#up,
            BlockDirection::North => props.r#north,
            BlockDirection::South => props.r#south,
            BlockDirection::West => props.r#west,
            BlockDirection::East => props.r#east,
        }
    }

    /// Returns whether any face bit is set.
    #[must_use]
    pub fn has_any_face(state: BlockStateId) -> bool {
        BlockDirection::all()
            .into_iter()
            .any(|dir| Self::has_face(state, dir))
    }

    /// Returns a new state with the given face set to `value`.
    #[must_use]
    pub fn with_face(state: BlockStateId, face: BlockDirection, value: bool) -> BlockStateId {
        let mut props = GlowLichenLikeProperties::from_state_id(state);
        match face {
            BlockDirection::Down => props.r#down = value,
            BlockDirection::Up => props.r#up = value,
            BlockDirection::North => props.r#north = value,
            BlockDirection::South => props.r#south = value,
            BlockDirection::West => props.r#west = value,
            BlockDirection::East => props.r#east = value,
        }
        BlockState::from_id(props.to_state_id(&Block::SCULK_VEIN)).id
    }

    fn with_waterlogged(state: BlockStateId, value: bool) -> BlockStateId {
        let mut props = GlowLichenLikeProperties::from_state_id(state);
        props.r#waterlogged = value;
        BlockState::from_id(props.to_state_id(&Block::SCULK_VEIN)).id
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generation::feature::features::sculk::test_utils::MockSculkLevel;
    use pumpkin_util::math::vector3::Vector3;

    #[test]
    fn discharged_water_keeps_the_spreaders_pending_tick() {
        use crate::generation::get_world_gen;
        use pumpkin_data::dimension::Dimension;
        use pumpkin_util::world_seed::Seed;
        let generator = get_world_gen(
            Seed(1),
            Dimension::OVERWORLD,
            false,
            Vec::new(),
            String::new(),
        );
        let mut chunk = ProtoChunk::new(0, 0, &generator);
        let pos = BlockPos::new(8, 64, 8);
        chunk.sculk_set(pos, Block::WATER.default_state);
        chunk.sculk_set(pos.north(), Block::STONE.default_state);
        assert!(VeinRules::spread_same_space(&mut chunk, pos));
        chunk.sculk_set(pos.north(), Block::SCULK.default_state);
        VeinRules::on_discharged(&mut chunk, pos);
        assert_eq!(chunk.sculk_get(pos), Some(Block::WATER.default_state.id));
        let mut sensor = pumpkin_data::block_properties::SculkSensorLikeProperties::default(
            &Block::SCULK_SENSOR,
        );
        sensor.waterlogged = true;
        for state in [
            Block::WATER.default_state.id,
            sensor.to_state_id(&Block::SCULK_SENSOR),
        ] {
            chunk.sculk_set(pos, state.to_state());
            VeinRules::postprocess(&mut chunk);
            assert_eq!(chunk.sculk_get(pos), Some(state));
            assert_eq!(
                chunk.custom_data.get_long_array(VeinRules::PENDING_VEINS),
                Some([pos.as_long()].as_slice())
            );
        }
    }

    #[test]
    fn wet_veins_extend_and_replace_lichen_without_losing_source_water() {
        use crate::generation::get_world_gen;
        use pumpkin_data::block_properties::WaterLikeProperties;
        use pumpkin_data::dimension::Dimension;
        use pumpkin_util::world_seed::Seed;
        let world_gen = get_world_gen(
            Seed(1),
            Dimension::OVERWORLD,
            false,
            Vec::new(),
            String::new(),
        );
        let mut chunk = crate::generation::proto_chunk::ProtoChunk::new(0, 0, &world_gen);
        let pos = BlockPos::new(8, 60, 8);
        chunk.sculk_set(pos.down(), Block::STONE.default_state);
        chunk.sculk_set(pos.north(), Block::STONE.default_state);
        let mut wet = GlowLichenLikeProperties::default(&Block::SCULK_VEIN);
        wet.down = true;
        wet.waterlogged = true;
        for block in [&Block::SCULK_VEIN, &Block::GLOW_LICHEN] {
            chunk.sculk_set(pos, wet.to_state_id(block).to_state());
            assert!(chunk.sculk_is_water_source(pos));
            assert!(VeinRules::spread_same_space(&mut chunk, pos));
            let mut expected = wet;
            expected.north = true;
            assert_eq!(
                chunk.sculk_get(pos),
                Some(expected.to_state_id(&Block::SCULK_VEIN))
            );
        }
        let flowing = WaterLikeProperties { level: 1 }.to_state_id(&Block::WATER);
        chunk.sculk_set(pos, flowing.to_state());
        assert!(!VeinRules::spread_same_space(&mut chunk, pos));
        assert_eq!(chunk.sculk_get(pos), Some(flowing));
    }

    #[test]
    fn vein_attaches_to_full_collision_face_without_sturdy_support() {
        let mut level = MockSculkLevel::new();
        let pos = BlockPos::new(8, 60, 8);
        let leaves = Block::AZALEA_LEAVES.default_state;
        assert!(!leaves.is_side_solid(BlockDirection::South));
        assert!(leaves.is_collision_face_full(BlockDirection::South));
        level.set_id(pos, Block::AIR.default_state.id);
        level.set_id(pos.north(), leaves.id);
        assert!(VeinRules::spread_same_space(&mut level, pos));
        assert!(VeinRules::has_face(
            level.sculk_get(pos).unwrap(),
            BlockDirection::North
        ));
    }

    #[test]
    fn spread_all_ignores_faces_added_during_call() {
        // The source state is snapshotted: the North face placed below
        // must not source an Up spread within the same call.
        let mut level = MockSculkLevel::new();
        let pos = BlockPos::new(0, 60, 0);
        let base = VeinRules::with_face(
            Block::SCULK_VEIN.default_state.id,
            BlockDirection::Down,
            true,
        );
        level.set_id(pos, base);
        level.set_id(
            pos.offset(BlockDirection::Down.to_offset()),
            Block::STONE.default_state.id,
        );
        level.set_id(
            pos.offset(BlockDirection::North.to_offset()),
            Block::STONE.default_state.id,
        );
        level.set_id(
            pos.offset(BlockDirection::Up.to_offset()),
            Block::STONE.default_state.id,
        );
        assert!(VeinRules::spread_all(&mut level, pos));
        let result = level.sculk_get(pos).expect("vein persists");
        assert!(VeinRules::has_face(result, BlockDirection::Down));
        assert!(VeinRules::has_face(result, BlockDirection::North));
        assert!(!VeinRules::has_face(result, BlockDirection::Up));
    }

    #[test]
    fn discharged_waterlogged_vein_restores_water_in_proto_view() {
        // A waterlogged vein with no faces holds water fluid, so discharge
        // must restore water rather than air.
        use crate::generation::get_world_gen;
        use crate::generation::proto_chunk::ProtoChunk;
        use pumpkin_data::dimension::Dimension;
        use pumpkin_util::world_seed::Seed;

        let world_gen = get_world_gen(
            Seed(1),
            Dimension::OVERWORLD,
            false,
            Vec::new(),
            String::new(),
        );
        let mut view = ProtoChunk::new(0, 0, &world_gen);
        let pos = BlockPos::new(0, 60, 0);
        assert!(view.sculk_get(pos.west()).is_none());
        let waterlogged = VeinRules::with_waterlogged(Block::SCULK_VEIN.default_state.id, true);
        view.sculk_set(pos, BlockState::from_id(waterlogged));
        VeinRules::on_discharged(&mut view, pos);
        assert!(
            view.sculk_get(pos)
                .is_some_and(|s| s.to_block_id() == BlockId::WATER)
        );
    }

    #[test]
    fn spread_type_same_position() {
        let pos = BlockPos::new(10, 60, 10);
        let (p, f) =
            SpreadType::SamePosition.spread_pos(pos, BlockDirection::Up, BlockDirection::North);
        assert_eq!(p, pos);
        assert_eq!(f, BlockDirection::Up);
    }

    #[test]
    fn spread_type_same_plane() {
        let pos = BlockPos::new(10, 60, 10);
        let (p, f) =
            SpreadType::SamePlane.spread_pos(pos, BlockDirection::East, BlockDirection::North);
        assert_eq!(p.0, Vector3::new(11, 60, 10));
        assert_eq!(f, BlockDirection::North);
    }

    #[test]
    fn spread_type_wrap_around() {
        let pos = BlockPos::new(10, 60, 10);
        let (p, f) =
            SpreadType::WrapAround.spread_pos(pos, BlockDirection::East, BlockDirection::North);
        assert_eq!(p.0, Vector3::new(11, 60, 9));
        assert_eq!(f, BlockDirection::West);
    }

    #[test]
    fn has_face_bit_operations() {
        let base = Block::SCULK_VEIN.default_state.id;
        assert!(!VeinRules::has_any_face(base));
        let with_up = VeinRules::with_face(base, BlockDirection::Up, true);
        assert!(VeinRules::has_face(with_up, BlockDirection::Up));
        assert!(!VeinRules::has_face(with_up, BlockDirection::Down));
        let removed = VeinRules::with_face(with_up, BlockDirection::Up, false);
        assert!(!VeinRules::has_any_face(removed));
    }
}
