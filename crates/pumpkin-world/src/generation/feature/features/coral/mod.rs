use crate::{generation::proto_chunk::GenerationCache, world::WorldPortalExt};
use pumpkin_data::{
    Block, BlockDirection, BlockId, BlockState,
    block_properties::{BlockProperties, LadderLikeProperties, SeaPickleLikeProperties},
    tag,
};
use pumpkin_util::{
    math::position::BlockPos,
    random::{RandomGenerator, RandomImpl},
};

pub mod coral_claw;
pub mod coral_mushroom;
pub mod coral_tree;

pub struct CoralFeature;

impl CoralFeature {
    pub fn generate_coral_piece<T: GenerationCache>(
        chunk: &mut T,
        block_registry: &dyn WorldPortalExt,
        random: &mut RandomGenerator,
        state: &BlockState,
        pos: BlockPos,
    ) -> bool {
        let block = GenerationCache::get_block_state(chunk, &pos.0).to_block_id();
        let above_pos = pos.up();
        let above_block = GenerationCache::get_block_state(chunk, &above_pos.0).to_block_id();

        if (block != BlockId::WATER && !block.has_tag(tag::Block::MINECRAFT_CORALS))
            || above_block != BlockId::WATER
        {
            return false;
        }
        if block_registry.can_place_at(Block::from_state_id(state.id), state, chunk, &pos) {
            chunk.set_block_state(&pos.0, state);
        }
        if random.next_f32() < 0.25 {
            if let Some(block_to_place_state) =
                Self::get_random_tag_entry(tag::Block::MINECRAFT_CORALS, random)
                && block_registry.can_place_at(
                    Block::from_state_id(block_to_place_state.id),
                    block_to_place_state,
                    chunk,
                    &above_pos,
                )
            {
                chunk.set_block_state(&above_pos.0, block_to_place_state);
            }
        } else if random.next_f32() < 0.05 {
            let mut props = SeaPickleLikeProperties::default(&Block::SEA_PICKLE);
            props.pickles = (random.next_bounded_i32(4) as u8) + 1;
            let state_id = props.to_state_id(&Block::SEA_PICKLE);
            let block_state = BlockState::from_id(state_id);
            if block_registry.can_place_at(
                Block::from_state_id(state_id),
                block_state,
                chunk,
                &above_pos,
            ) {
                chunk.set_block_state(&above_pos.0, block_state);
            }
        }
        for dir in BlockDirection::horizontal_worldgen() {
            let dir_pos = pos.offset(dir.to_offset());
            if random.next_f32() >= 0.2
                || GenerationCache::get_block_state(chunk, &dir_pos.0).to_block_id()
                    != BlockId::WATER
            {
                continue;
            }
            let Some(wall_coral) =
                Self::get_random_tag_entry_block(tag::Block::MINECRAFT_WALL_CORALS, random)
            else {
                continue;
            };
            // Vanilla `RotatedBlockProvider` sets the facing only where the block has one.
            // TODO: it also turns blocks with other properties beside the facing, or an axis.
            let mut state_id = wall_coral.default_state.id;
            if LadderLikeProperties::handles_block_id(wall_coral.id) {
                let mut props = LadderLikeProperties::from_state_id(state_id);
                props.facing = dir;
                state_id = props.to_state_id(wall_coral);
            }
            let block_state = state_id.to_state();

            if block_registry.can_place_at(wall_coral, block_state, chunk, &dir_pos) {
                chunk.set_block_state(&dir_pos.0, block_state);
            }
        }

        true
    }

    pub fn get_random_tag_entry(
        tag: tag::Tag,
        random: &mut RandomGenerator,
    ) -> Option<&'static BlockState> {
        Self::get_random_tag_entry_block(tag, random).map(|block| block.default_state)
    }

    /// None when a data pack emptied the tag.
    pub fn get_random_tag_entry_block(
        tag: tag::Tag,
        random: &mut RandomGenerator,
    ) -> Option<&'static Block> {
        let values = tag.ids();
        if values.is_empty() {
            return None;
        }
        let value = values[random.next_bounded_i32(values.len() as i32) as usize];
        let id = BlockId::new(value).unwrap_or(BlockId::AIR);
        Some(id.to_block())
    }
}
