use pumpkin_data::block_properties::{SpeleothemThickness, VerticalDirection};
use pumpkin_data::fluid::Fluid;
use pumpkin_data::loaded_tags::HolderSet;
use pumpkin_data::speleothem::SpeleothemState;
use pumpkin_data::{Block, BlockDirection, BlockStateId};
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::{cos, sin};

use crate::generation::proto_chunk::GenerationCache;

pub mod cluster;
pub mod large;
pub mod single;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BaseBlockTransformer {
    None,
    SetAttached,
}

impl BaseBlockTransformer {
    fn transform(self, mut state: SpeleothemState) -> SpeleothemState {
        if self == Self::SetAttached {
            state.attached = true;
        }
        state
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Column {
    pub floor: Option<i32>,
    pub ceiling: Option<i32>,
}

impl Column {
    #[must_use]
    pub fn height(self) -> Option<i32> {
        Some(self.ceiling? - self.floor? - 1)
    }

    #[must_use]
    pub const fn with_floor(self, floor: Option<i32>) -> Self {
        Self {
            floor,
            ceiling: self.ceiling,
        }
    }

    pub fn scan<T: GenerationCache>(
        chunk: &T,
        pos: BlockPos,
        search_range: i32,
        inside_column: impl Fn(BlockStateId) -> bool,
        valid_edge: impl Fn(BlockStateId) -> bool,
    ) -> Option<Self> {
        if !inside_column(GenerationCache::get_block_state(chunk, &pos.0)) {
            return None;
        }
        let ceiling =
            Self::scan_direction(chunk, pos, search_range, &inside_column, &valid_edge, 1);
        let floor = Self::scan_direction(chunk, pos, search_range, &inside_column, &valid_edge, -1);
        Some(Self { floor, ceiling })
    }

    fn scan_direction<T: GenerationCache>(
        chunk: &T,
        pos: BlockPos,
        search_range: i32,
        inside_column: &impl Fn(BlockStateId) -> bool,
        valid_edge: &impl Fn(BlockStateId) -> bool,
        step: i32,
    ) -> Option<i32> {
        let mut cursor = pos;
        let mut i = 1;
        while i < search_range && inside_column(GenerationCache::get_block_state(chunk, &cursor.0))
        {
            cursor = cursor.up_height(step);
            i += 1;
        }
        valid_edge(GenerationCache::get_block_state(chunk, &cursor.0)).then_some(cursor.0.y)
    }
}

#[must_use]
pub const fn at_y(pos: BlockPos, y: i32) -> BlockPos {
    BlockPos::new(pos.0.x, y, pos.0.z)
}

#[must_use]
pub fn speleothem_height(
    xz_distance_from_center: f64,
    speleothem_radius: f64,
    scale: f64,
    bluntness: f64,
) -> f64 {
    const CUTOFF: f64 = 0.384;
    let xz_distance_from_center = xz_distance_from_center.max(bluntness);
    let r = xz_distance_from_center / speleothem_radius * CUTOFF;
    let part1 = 0.75 * r.powf(4.0 / 3.0);
    let part2 = r.powf(2.0 / 3.0);
    let part3 = (1.0 / 3.0) * r.ln();
    let height_relative_to_max_radius = (scale * (part1 - part2 - part3)).max(0.0);
    height_relative_to_max_radius / CUTOFF * speleothem_radius
}

pub fn is_circle_mostly_embedded_in_stone<T: GenerationCache>(
    chunk: &T,
    center: BlockPos,
    xz_radius: i32,
) -> bool {
    if is_empty_or_water_or_lava(GenerationCache::get_block_state(chunk, &center.0)) {
        return false;
    }
    let angle_increment = 6.0 / xz_radius as f32;
    let mut angle = 0.0f32;
    while angle < std::f32::consts::TAU {
        let dx = (cos(angle) * xz_radius as f32) as i32;
        let dz = (sin(angle) * xz_radius as f32) as i32;
        if is_empty_or_water_or_lava(GenerationCache::get_block_state(
            chunk,
            &center.add(dx, 0, dz).0,
        )) {
            return false;
        }
        angle += angle_increment;
    }
    true
}

fn is_block(state: BlockStateId, block: &Block) -> bool {
    state.to_block() == block
}

#[must_use]
pub fn is_empty_or_water(state: BlockStateId) -> bool {
    state.to_state().is_air() || is_block(state, &Block::WATER)
}

#[must_use]
pub fn is_neither_empty_nor_water(state: BlockStateId) -> bool {
    !state.to_state().is_air() && !is_block(state, &Block::WATER)
}

#[must_use]
pub fn is_empty_or_water_or_lava(state: BlockStateId) -> bool {
    is_empty_or_water(state) || is_block(state, &Block::LAVA)
}

#[must_use]
pub fn is_base(state: BlockStateId, base_block: &Block, replaceable_blocks: HolderSet) -> bool {
    let block = state.to_block();
    block == base_block || replaceable_blocks.contains(block.id.as_u16())
}

#[must_use]
pub fn is_base_or_lava(
    state: BlockStateId,
    base_block: &Block,
    replaceable_blocks: HolderSet,
) -> bool {
    is_base(state, base_block, replaceable_blocks) || is_block(state, &Block::LAVA)
}

pub fn place_base_block_if_possible<T: GenerationCache>(
    chunk: &mut T,
    pos: BlockPos,
    base_block: &Block,
    replaceable_blocks: HolderSet,
) -> bool {
    let block = GenerationCache::get_block_state(chunk, &pos.0).to_block();
    if replaceable_blocks.contains(block.id.as_u16()) {
        chunk.set_block_state(&pos.0, base_block.default_state);
        true
    } else {
        false
    }
}

#[expect(clippy::too_many_arguments, reason = "mirrors vanilla's signature")]
pub fn grow_speleothem<T: GenerationCache>(
    chunk: &mut T,
    start_pos: BlockPos,
    tip_direction: BlockDirection,
    height: i32,
    merged_tip: bool,
    base_block: &Block,
    pointed_block: &'static Block,
    replaceable_blocks: HolderSet,
    base_block_transformer: BaseBlockTransformer,
) {
    let base_pos = start_pos.offset(tip_direction.opposite().to_offset());
    if !is_base(
        GenerationCache::get_block_state(chunk, &base_pos.0),
        base_block,
        replaceable_blocks,
    ) {
        return;
    }

    let vertical_direction = if tip_direction == BlockDirection::Down {
        VerticalDirection::Down
    } else {
        VerticalDirection::Up
    };
    let mut pos = start_pos;
    for remaining_length in (1..=height).rev() {
        let is_column_base = remaining_length == height;
        let thickness = if remaining_length == 2 {
            SpeleothemThickness::Frustum
        } else if remaining_length == 1 {
            if merged_tip {
                SpeleothemThickness::TipMerge
            } else {
                SpeleothemThickness::Tip
            }
        } else if is_column_base {
            SpeleothemThickness::Base
        } else {
            SpeleothemThickness::Middle
        };

        let mut state = SpeleothemState::default_for(pointed_block);
        state.tip_direction = vertical_direction;
        state.thickness = thickness;
        if is_column_base {
            state = base_block_transformer.transform(state);
        }
        state.waterlogged = chunk
            .get_fluid_and_fluid_state(&pos.0)
            .0
            .matches_type(&Fluid::WATER);
        chunk.set_block_state(&pos.0, state.to_state(pointed_block).to_state());
        pos = pos.offset(tip_direction.to_offset());
    }
}
