//! Sculk-patch generation: charge cursors that spread sculk and place
//! sensor / shrieker growths.
//!
//! Organised into three sub-modules:
//! - [`spreader`] — cursor movement, charge decay, merging.
//! - [`vein`]     — multiface (sculk vein) spreading via support faces.
//! - [`growth`]   — sculk sensor / shrieker placement rules.

#[cfg(test)]
use pumpkin_data::Block;
use pumpkin_data::BlockDirection;
use pumpkin_data::BlockId;
use pumpkin_data::BlockState;
use pumpkin_data::BlockStateId;
use pumpkin_data::fluid::Fluid;
use pumpkin_data::tag::Block::MINECRAFT_SCULK_REPLACEABLE;
use pumpkin_data::tag::Block::MINECRAFT_SCULK_REPLACEABLE_WORLD_GEN;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;

pub mod growth;
pub mod spreader;
pub mod vein;

/// The 18 non-corner neighbours of a block.
///
/// Every offset in the 3×3×3 cube that shares at least one zero-axis
/// (i.e. is NOT a corner) and is not the centre itself.
pub const NON_CORNER_NEIGHBOURS: [Vector3<i32>; 18] = [
    // BlockPos.betweenClosedStream advances X first, then Y, then Z.
    Vector3::new(0, -1, -1),
    Vector3::new(-1, 0, -1),
    Vector3::new(0, 0, -1),
    Vector3::new(1, 0, -1),
    Vector3::new(0, 1, -1),
    Vector3::new(-1, -1, 0),
    Vector3::new(0, -1, 0),
    Vector3::new(1, -1, 0),
    Vector3::new(-1, 0, 0),
    Vector3::new(1, 0, 0),
    Vector3::new(-1, 1, 0),
    Vector3::new(0, 1, 0),
    Vector3::new(1, 1, 0),
    Vector3::new(0, -1, 1),
    Vector3::new(-1, 0, 1),
    Vector3::new(0, 0, 1),
    Vector3::new(1, 0, 1),
    Vector3::new(0, 1, 1),
];

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SpreadResult {
    Rejected,
    /// A plugin changed the target. Stop this search without running placement effects.
    Replaced,
    Placed,
}

/// Abstraction over the level that the sculk spreader reads and writes.
///
/// Implemented for both regional and single-chunk generation caches.
pub trait SculkLevel {
    /// Returns the block state at `pos`, or `None` if the position is
    /// unwritable (out of the generating chunk). A `None` is treated as a
    /// solid obstacle by the spreader — cursors cannot move through it.
    fn sculk_get(&self, pos: BlockPos) -> Option<BlockStateId>;

    /// Sets the block state at `pos`. No-op if the position is unwritable.
    fn sculk_set(&mut self, pos: BlockPos, state: &'static BlockState);

    /// Runtime implementations recheck placement conditions after a plugin callback.
    fn sculk_spread(
        &mut self,
        pos: BlockPos,
        state: &'static BlockState,
        _still_valid: &dyn Fn(&dyn SculkLevel) -> bool,
    ) -> SpreadResult {
        self.sculk_set(pos, state);
        SpreadResult::Placed
    }

    fn sculk_spread_sound(&self, _pos: BlockPos) {}

    fn sculk_charge_event(&self, _pos: BlockPos, _data: i32) {}

    /// Recheck a spread face once neighboring chunks have finished decoration.
    fn sculk_mark_vein(&mut self, _pos: BlockPos) {}

    /// Whether the position is completely empty (air or void).
    fn sculk_is_air(&self, pos: BlockPos) -> bool;

    /// Whether the position holds water (source).
    fn sculk_is_water_source(&self, pos: BlockPos) -> bool;

    /// Whether the position holds water (any water fluid state).
    fn sculk_is_water(&self, pos: BlockPos) -> bool;

    /// Whether the face of the block at `pos` in the given direction is
    /// sturdy (equivalent to Java `isFaceSturdy`).
    fn sculk_is_face_sturdy(&self, pos: BlockPos, face: BlockDirection) -> bool;

    /// Whether `face` is a side of an open shulker box, where no vein holds.
    fn sculk_is_open_shulker_box_side(&self, _pos: BlockPos, _face: BlockDirection) -> bool {
        false
    }

    /// Whether the block at `pos` is a full cube (collision-shape full block,
    /// used by `canSpreadFrom`).
    fn sculk_is_full_cube(&self, pos: BlockPos) -> bool;
}

/// Returns `true` if the block id behaves like sculk for spreading.
///
/// Only `sculk` and `sculk_vein` qualify. Sensors, shriekers and catalysts
/// are plain blocks and use the default behaviour when a cursor visits
/// them.
#[must_use]
pub const fn is_sculk_behaviour(id: BlockId) -> bool {
    matches!(id, BlockId::SCULK | BlockId::SCULK_VEIN)
}

/// Returns `true` if the block id is tagged `minecraft:sculk_replaceable`.
#[must_use]
pub fn is_sculk_replaceable(id: BlockId) -> bool {
    id.has_tag(MINECRAFT_SCULK_REPLACEABLE)
}

/// Returns `true` if the block id is tagged
/// `minecraft:sculk_replaceable_world_gen`.
#[must_use]
pub fn is_sculk_replaceable_world_gen(id: BlockId) -> bool {
    id.has_tag(MINECRAFT_SCULK_REPLACEABLE_WORLD_GEN)
}

/// Checks whether a sculk patch can originate at the given position.
pub fn can_spread_from(level: &dyn SculkLevel, pos: BlockPos) -> bool {
    let Some(state) = level.sculk_get(pos) else {
        return false;
    };
    let block_id = state.to_block_id();
    if is_sculk_behaviour(block_id) {
        return true;
    }
    // Only air or an actual water block holding a source qualifies;
    // a waterlogged non-water block does not.
    if !(level.sculk_is_air(pos) || block_id == BlockId::WATER && level.sculk_is_water_source(pos))
    {
        return false;
    }
    // Position is air or water source — needs a full-cube neighbour.
    BlockDirection::all()
        .into_iter()
        .any(|dir| level.sculk_is_full_cube(pos.offset(dir.to_offset())))
}

/// Convenience: resolve the block id at a position, defaulting to air when
/// unwritable.
pub fn sculk_block_id(level: &dyn SculkLevel, pos: BlockPos) -> BlockId {
    level
        .sculk_get(pos)
        .map_or(BlockId::AIR, BlockStateId::to_block_id)
}

// Blanket impl for any type implementing GenerationCache (post-terrain case).

use crate::generation::proto_chunk::GenerationCache;

/// Blanket implementation of `SculkLevel` for every type that implements
/// `GenerationCache`. This covers the `Cache` used during post-terrain
/// feature generation.
impl<T: GenerationCache> SculkLevel for T {
    fn sculk_get(&self, pos: BlockPos) -> Option<BlockStateId> {
        self.contains_feature_position(pos)
            .then(|| GenerationCache::get_block_state(self, &pos.0))
    }

    fn sculk_set(&mut self, pos: BlockPos, state: &'static BlockState) {
        self.set_feature_block(pos, state);
    }

    fn sculk_mark_vein(&mut self, pos: BlockPos) {
        if let Some(chunk) = self.get_chunk_mut(pos.0.x >> 4, pos.0.z >> 4) {
            vein::VeinRules::mark_for_postprocessing(chunk, pos);
        }
    }

    fn sculk_is_air(&self, pos: BlockPos) -> bool {
        GenerationCache::is_air(self, &pos.0)
    }

    fn sculk_is_water_source(&self, pos: BlockPos) -> bool {
        let (fluid, fluid_state) = GenerationCache::get_fluid_and_fluid_state(self, &pos.0);
        *fluid == Fluid::WATER && fluid_state.is_source
    }

    fn sculk_is_water(&self, pos: BlockPos) -> bool {
        let (fluid, _fluid_state) = GenerationCache::get_fluid_and_fluid_state(self, &pos.0);
        *fluid == Fluid::WATER
    }

    fn sculk_is_face_sturdy(&self, pos: BlockPos, face: BlockDirection) -> bool {
        self.sculk_get(pos)
            .is_some_and(|s| s.to_state().is_side_solid(face))
    }

    fn sculk_is_full_cube(&self, pos: BlockPos) -> bool {
        self.sculk_get(pos)
            .is_some_and(|s| s.to_state().is_full_cube())
    }
}

#[cfg(test)]
pub mod test_utils {
    use super::*;
    use std::collections::HashMap;

    /// In-memory [`SculkLevel`] used by the unit tests of the sculk
    /// sub-modules. Mirrors the proto-chunk view: water is detected from the
    /// block state, and missing positions read as air.
    pub struct MockSculkLevel {
        pub(crate) blocks: HashMap<BlockPos, BlockStateId>,
    }

    impl MockSculkLevel {
        pub(crate) fn new() -> Self {
            Self {
                blocks: HashMap::new(),
            }
        }

        pub(crate) fn set_id(&mut self, pos: BlockPos, id: BlockStateId) {
            self.blocks.insert(pos, id);
        }
    }

    impl SculkLevel for MockSculkLevel {
        fn sculk_get(&self, pos: BlockPos) -> Option<BlockStateId> {
            self.blocks.get(&pos).copied()
        }

        fn sculk_set(&mut self, pos: BlockPos, state: &'static BlockState) {
            self.blocks.insert(pos, state.id);
        }

        fn sculk_is_air(&self, pos: BlockPos) -> bool {
            self.sculk_get(pos).is_none_or(|s| s.to_state().is_air())
        }

        fn sculk_is_water_source(&self, pos: BlockPos) -> bool {
            self.sculk_get(pos).is_some_and(|state| {
                let (fluid, state) = Fluid::fluid_state_of(state);
                *fluid == Fluid::WATER && state.is_source
            })
        }

        fn sculk_is_water(&self, pos: BlockPos) -> bool {
            self.sculk_get(pos)
                .is_some_and(|s| *Fluid::of_block_state(s) == Fluid::WATER)
        }

        fn sculk_is_face_sturdy(&self, pos: BlockPos, face: BlockDirection) -> bool {
            self.sculk_get(pos)
                .is_some_and(|s| s.to_state().is_side_solid(face))
        }

        fn sculk_is_full_cube(&self, pos: BlockPos) -> bool {
            self.sculk_get(pos)
                .is_some_and(|s| s.to_state().is_full_cube())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use test_utils::MockSculkLevel;

    #[test]
    fn can_spread_from_water_source_origin() {
        // A water-source origin with a full-cube neighbour is a valid spread
        // origin (regression: proto-chunk view must detect water).
        let mut level = MockSculkLevel::new();
        let origin = BlockPos::new(0, 60, 0);
        level.set_id(origin, Block::WATER.default_state.id);
        level.set_id(origin.up(), Block::STONE.default_state.id);
        assert!(can_spread_from(&level, origin));
        let flowing = pumpkin_data::block_properties::WaterLikeProperties { level: 1 };
        level.set_id(origin, flowing.to_state_id(&Block::WATER));
        assert!(!can_spread_from(&level, origin));
    }

    #[test]
    fn can_spread_from_rejects_solid_origin() {
        let mut level = MockSculkLevel::new();
        let origin = BlockPos::new(0, 60, 0);
        level.set_id(origin, Block::STONE.default_state.id);
        assert!(!can_spread_from(&level, origin));
    }

    #[test]
    fn sculk_behaviour_implementations() {
        // Only sculk and sculk vein count as sculk behaviour here.
        assert!(is_sculk_behaviour(BlockId::SCULK));
        assert!(is_sculk_behaviour(BlockId::SCULK_VEIN));
        assert!(!is_sculk_behaviour(BlockId::SCULK_CATALYST));
        assert!(!is_sculk_behaviour(BlockId::SCULK_SENSOR));
        assert!(!is_sculk_behaviour(BlockId::CALIBRATED_SCULK_SENSOR));
        assert!(!is_sculk_behaviour(BlockId::SCULK_SHRIEKER));
    }

    #[test]
    fn can_spread_from_rejects_waterlogged_non_water_origin() {
        // Spreading requires air or an actual water block; a waterlogged
        // slab (water fluid, non-water block) with a full-cube neighbour
        // must not start spreading.
        let origin = BlockPos::new(0, 60, 0);
        let mut level = MockSculkLevel::new();
        let mut slab =
            pumpkin_data::block_properties::WhiteWoolSlabLikeProperties::default(&Block::OAK_SLAB);
        slab.waterlogged = true;
        level.set_id(origin, slab.to_state_id(&Block::OAK_SLAB));
        level.set_id(origin.up(), Block::STONE.default_state.id);
        assert!(level.sculk_is_water_source(origin));
        assert!(!can_spread_from(&level, origin));
    }

    #[test]
    fn can_spread_from_rejects_sensor_origin() {
        // A sensor is neither sculk behaviour nor air/water, so spreading
        // cannot start at it.
        let mut level = MockSculkLevel::new();
        let origin = BlockPos::new(0, 60, 0);
        level.set_id(origin, Block::SCULK_SENSOR.default_state.id);
        assert!(!can_spread_from(&level, origin));
    }
}
