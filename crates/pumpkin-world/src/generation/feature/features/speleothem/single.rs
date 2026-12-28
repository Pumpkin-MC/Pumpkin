use pumpkin_data::loaded_tags::HolderSet;
use pumpkin_data::{Block, BlockDirection, HorizontalFacingExt};
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::random::{RandomGenerator, RandomImpl};

use super::{
    BaseBlockTransformer, grow_speleothem, is_base, is_empty_or_water, place_base_block_if_possible,
};
use crate::generation::proto_chunk::GenerationCache;

pub struct SpeleothemFeature {
    pub base_block: &'static Block,
    pub pointed_block: &'static Block,
    pub replaceable_blocks: HolderSet,
    pub chance_of_taller_generation: f32,
    pub chance_of_directional_spread: f32,
    pub chance_of_spread_radius2: f32,
    pub chance_of_spread_radius3: f32,
}

impl SpeleothemFeature {
    pub fn generate<T: GenerationCache>(
        &self,
        chunk: &mut T,
        random: &mut RandomGenerator,
        origin: BlockPos,
    ) -> bool {
        let Some(tip_direction) = self.get_tip_direction(chunk, origin, random) else {
            return false;
        };

        let root_pos = origin.offset(tip_direction.opposite().to_offset());
        self.create_patch_of_base_blocks(chunk, random, root_pos);
        let height = if random.next_f32() < self.chance_of_taller_generation
            && is_empty_or_water(GenerationCache::get_block_state(
                chunk,
                &origin.offset(tip_direction.to_offset()).0,
            )) {
            2
        } else {
            1
        };
        grow_speleothem(
            chunk,
            origin,
            tip_direction,
            height,
            false,
            self.base_block,
            self.pointed_block,
            self.replaceable_blocks,
            BaseBlockTransformer::None,
        );
        true
    }

    fn get_tip_direction<T: GenerationCache>(
        &self,
        chunk: &T,
        pos: BlockPos,
        random: &mut RandomGenerator,
    ) -> Option<BlockDirection> {
        let can_place_above = is_base(
            GenerationCache::get_block_state(chunk, &pos.up().0),
            self.base_block,
            self.replaceable_blocks,
        );
        let can_place_below = is_base(
            GenerationCache::get_block_state(chunk, &pos.down().0),
            self.base_block,
            self.replaceable_blocks,
        );
        match (can_place_above, can_place_below) {
            (true, true) => Some(if random.next_bool() {
                BlockDirection::Down
            } else {
                BlockDirection::Up
            }),
            (true, false) => Some(BlockDirection::Down),
            (false, true) => Some(BlockDirection::Up),
            (false, false) => None,
        }
    }

    fn create_patch_of_base_blocks<T: GenerationCache>(
        &self,
        chunk: &mut T,
        random: &mut RandomGenerator,
        pos: BlockPos,
    ) {
        place_base_block_if_possible(chunk, pos, self.base_block, self.replaceable_blocks);
        for direction in BlockDirection::horizontal_worldgen() {
            if random.next_f32() > self.chance_of_directional_spread {
                continue;
            }
            let pos1 = pos.offset(direction.to_block_direction().to_offset());
            place_base_block_if_possible(chunk, pos1, self.base_block, self.replaceable_blocks);
            if random.next_f32() > self.chance_of_spread_radius2 {
                continue;
            }
            let pos2 = pos1.offset(BlockDirection::random(random).to_offset());
            place_base_block_if_possible(chunk, pos2, self.base_block, self.replaceable_blocks);
            if random.next_f32() > self.chance_of_spread_radius3 {
                continue;
            }
            let pos3 = pos2.offset(BlockDirection::random(random).to_offset());
            place_base_block_if_possible(chunk, pos3, self.base_block, self.replaceable_blocks);
        }
    }
}
