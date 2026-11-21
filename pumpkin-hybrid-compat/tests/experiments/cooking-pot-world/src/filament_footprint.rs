use pumpkin_core::world::{World, block_tick_extension::BlockChanges};
use pumpkin_data::{Block, BlockState, BlockStateId, block_registry::DynamicBlockInfo};
use pumpkin_hybrid_compat::worldgen::filament::{DecorationFacing, DecorationFootprint};
use pumpkin_util::math::{position::BlockPos, vector3::Vector3};

pub(super) const PART: &str = "part";

pub(super) struct Part<'a> {
    pub index: usize,
    pub root: BlockPos,
    block: &'static Block,
    info: &'static DynamicBlockInfo,
    state_index: u16,
    offsets: &'a [[i32; 3]],
}

impl<'a> Part<'a> {
    pub fn new(
        footprint: &'a DecorationFootprint,
        position: BlockPos,
        state: BlockStateId,
    ) -> Option<Self> {
        let block = Block::from_state_id(state);
        let info = block.dynamic_info()?;
        let state_index = info.state_index(state)?;
        let offsets = footprint.offsets(match info.value(state_index, "facing") {
            Some("south") => DecorationFacing::South,
            Some("west") => DecorationFacing::West,
            Some("east") => DecorationFacing::East,
            _ => DecorationFacing::North,
        });
        let index = info.value(state_index, PART)?.parse().ok()?;
        let &[x, y, z] = offsets.get(index)?;
        Some(Self {
            index,
            root: BlockPos(position.0 - Vector3::new(x, y, z)),
            block,
            info,
            state_index,
            offsets,
        })
    }

    fn state(&self, part: usize, waterlogged: bool) -> Option<BlockStateId> {
        let index = self
            .info
            .with_value(self.state_index, PART, &part.to_string())?;
        let state = self.block.states[usize::from(index)].id;
        Some(
            self.block
                .set_waterlogged(state, waterlogged)
                .unwrap_or(state),
        )
    }

    pub fn members(&self) -> impl Iterator<Item = (usize, BlockPos)> + '_ {
        self.offsets
            .iter()
            .enumerate()
            .map(|(part, &[x, y, z])| (part, BlockPos(self.root.0 + Vector3::new(x, y, z))))
    }

    pub fn matches(&self, part: usize, state: BlockStateId) -> bool {
        self.state(part, state.is_waterlogged()) == Some(state)
    }

    pub fn removal(
        &self,
        world: &World,
        position: BlockPos,
        state: BlockStateId,
    ) -> Option<BlockChanges> {
        let mut changes = Vec::new();
        for (part, member) in self.members() {
            let current = world.get_block_state_id_if_loaded(&member)?;
            if member == position && current != state {
                return None;
            }
            if self.matches(part, current) {
                changes.push((member, current, replacement_after_break(current)));
            }
        }
        Some(changes)
    }

    pub fn placement(&self, world: &World) -> Option<BlockChanges> {
        self.members()
            .map(|(part, position)| {
                let expected = world.get_block_state_id_if_loaded(&position)?;
                if !BlockState::from_id(expected).replaceable() {
                    return None;
                }
                let wet = expected == Block::WATER.default_state.id || expected.is_waterlogged();
                Some((position, expected, self.state(part, wet)?))
            })
            .collect()
    }

    pub fn visual_dimensions(&self) -> [f32; 2] {
        let mut min = [0; 3];
        let mut max = [0; 3];
        for offset in self.offsets {
            for axis in 0..3 {
                min[axis] = min[axis].min(offset[axis]);
                max[axis] = max[axis].max(offset[axis]);
            }
        }
        let [x, y, z] = std::array::from_fn(|axis| max[axis] - min[axis] + 1);
        [x.max(z) as f32, y as f32]
    }
}

pub(super) fn replacement_after_break(state: BlockStateId) -> BlockStateId {
    if state.is_waterlogged() {
        Block::WATER.default_state.id
    } else {
        BlockStateId::AIR
    }
}
