//! Vanilla `PistonMovingBlockEntity.saveAdditional` / `loadAdditional`.

use pumpkin_data::{Block, BlockDirection, BlockState};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_world::block::BlockStateCodec;

const BLOCK_STATE: &str = "blockState";
const FACING: &str = "facing";
const PROGRESS: &str = "progress";
const EXTENDING: &str = "extending";
const SOURCE: &str = "source";

/// The saved fields of a moving block.
#[derive(Clone, Copy)]
pub struct MovingBlockData {
    pub moved_state: &'static BlockState,
    pub direction: BlockDirection,
    /// Vanilla saves `progressO`, the progress before the last tick.
    pub progress: f32,
    pub extending: bool,
    pub source: bool,
}

impl MovingBlockData {
    /// The saved progress alone, without decoding the moved block state.
    #[must_use]
    pub fn saved_progress(nbt: &NbtCompound) -> f32 {
        nbt.get_numeric_float(PROGRESS).unwrap_or(0.0)
    }

    /// Vanilla falls back to air, down, 0, not extending and not a source for missing fields,
    /// and reads `facing` and `progress` from any numeric tag.
    #[must_use]
    pub fn read(nbt: &NbtCompound) -> Self {
        let moved_state = nbt
            .get_compound(BLOCK_STATE)
            .and_then(BlockStateCodec::state_from_nbt)
            .map_or(Block::AIR.default_state, BlockState::from_id);
        let direction = nbt
            .get_numeric_byte(FACING)
            // Vanilla `Direction.from3DDataValue`.
            .and_then(|facing| BlockDirection::from_index((facing % 6).unsigned_abs()))
            .unwrap_or(BlockDirection::Down);
        Self {
            moved_state,
            direction,
            progress: nbt.get_numeric_float(PROGRESS).unwrap_or(0.0),
            extending: nbt.get_bool(EXTENDING).unwrap_or(false),
            source: nbt.get_bool(SOURCE).unwrap_or(false),
        }
    }

    pub fn write(&self, nbt: &mut NbtCompound) {
        nbt.put_compound(
            BLOCK_STATE,
            BlockStateCodec::state_to_nbt(self.moved_state.id),
        );
        nbt.put_byte(FACING, self.direction.to_index() as i8);
        nbt.put_float(PROGRESS, self.progress);
        nbt.put_bool(EXTENDING, self.extending);
        nbt.put_bool(SOURCE, self.source);
    }
}

#[cfg(test)]
mod tests {
    use pumpkin_data::block_properties::StickyPistonLikeProperties;
    use pumpkin_data::{Block, BlockDirection, BlockState};
    use pumpkin_nbt::compound::NbtCompound;

    use super::MovingBlockData;

    #[test]
    fn moved_state_survives_a_save() {
        let mut props = StickyPistonLikeProperties::default(&Block::STICKY_PISTON);
        props.extended = false;
        let moved_state = BlockState::from_id(props.to_state_id(&Block::STICKY_PISTON));
        let data = MovingBlockData {
            moved_state,
            direction: BlockDirection::East,
            progress: 0.5,
            extending: true,
            source: false,
        };
        let mut nbt = NbtCompound::new();
        data.write(&mut nbt);

        // Vanilla `BlockState.CODEC` layout: {Name, Properties}.
        assert_eq!(
            nbt.get_compound("blockState")
                .and_then(|block_state| block_state.get_string("Name")),
            Some("minecraft:sticky_piston")
        );

        let read = MovingBlockData::read(&nbt);
        assert_eq!(read.moved_state.id, moved_state.id);
        assert_eq!(read.direction, BlockDirection::East);
        assert!((read.progress - 0.5).abs() < f32::EPSILON);
        assert!(read.extending);
        assert!(!read.source);
    }

    #[test]
    fn facing_out_of_range_wraps_like_vanilla() {
        for (byte, expected) in [
            (6, BlockDirection::Down),
            (7, BlockDirection::Up),
            (-1, BlockDirection::Up),
            (-8, BlockDirection::North),
        ] {
            let mut nbt = NbtCompound::new();
            nbt.put_byte("facing", byte);
            assert_eq!(
                MovingBlockData::read(&nbt).direction,
                expected,
                "facing {byte}"
            );
        }
    }
}
