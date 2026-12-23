use crate::block::{
    BlockBehaviour, BlockMetadata, CanPlaceAtArgs, GetStateForNeighborUpdateArgs, RandomTickArgs,
    blocks::plant::{
        PlantBlockBase,
        crop::{CropBlockBase, MIN_GROWTH_LIGHT, get_available_moisture},
    },
};
use pumpkin_data::{
    Block, BlockDirection, BlockId, BlockStateId,
    block_properties::{HorizontalFacing, WallTorchLikeProperties, WheatLikeProperties},
    tag::{self, Taggable},
};
use pumpkin_util::{
    math::position::BlockPos,
    random::{RandomGenerator, xoroshiro128::Xoroshiro},
};
use pumpkin_world::world::{BlockAccessor, BlockFlags};
use rand::RngExt;

type StemProperties = WheatLikeProperties;
type AttachedStemProperties = WallTorchLikeProperties;

pub struct StemBlock;

impl BlockMetadata for StemBlock {
    fn ids() -> Box<[BlockId]> {
        [BlockId::PUMPKIN_STEM, BlockId::MELON_STEM].into()
    }
}

impl StemBlock {
    fn state_with_age(block: &Block, state: BlockStateId, age: i32) -> BlockStateId {
        let mut props = StemProperties::from_state_id(state);
        props.age = age as u8;
        props.to_state_id(block)
    }

    fn get_attached_stem(dir: HorizontalFacing, block: &Block) -> BlockStateId {
        let attached_block = match block.id {
            id if id == Block::PUMPKIN_STEM.id => &Block::ATTACHED_PUMPKIN_STEM,
            id if id == Block::MELON_STEM.id => &Block::ATTACHED_MELON_STEM,
            _ => &Block::ATTACHED_MELON_STEM, // Should never happen
        };
        let mut props = AttachedStemProperties::default(attached_block);
        props.facing = dir;
        props.to_state_id(attached_block)
    }

    fn get_gourd(block: &Block) -> &Block {
        match block.id {
            id if id == Block::PUMPKIN_STEM.id => &Block::PUMPKIN,
            id if id == Block::MELON_STEM.id => &Block::MELON,
            _ => &Block::MELON, // Should never happen
        }
    }

    fn can_survive(stem_block: &Block, block_accessor: &dyn BlockAccessor, pos: &BlockPos) -> bool {
        let below = block_accessor.get_block(&pos.down());
        if stem_block == &Block::PUMPKIN_STEM {
            below.has_tag(&tag::Block::MINECRAFT_SUPPORTS_PUMPKIN_STEM)
        } else {
            below.has_tag(&tag::Block::MINECRAFT_SUPPORTS_MELON_STEM)
        }
    }

    fn supports_fruit(stem_block: &Block, under_block: &Block) -> bool {
        if stem_block == &Block::PUMPKIN_STEM {
            under_block.has_tag(&tag::Block::MINECRAFT_SUPPORTS_PUMPKIN_STEM_FRUIT)
        } else {
            under_block.has_tag(&tag::Block::MINECRAFT_SUPPORTS_MELON_STEM_FRUIT)
        }
    }
}

impl BlockBehaviour for StemBlock {
    fn is_valid_bonemeal_target(&self, args: crate::block::BonemealArgs<'_>) -> bool {
        <Self as CropBlockBase>::is_valid_bonemeal_target(self, args.world, args.position)
    }

    fn perform_bonemeal(&self, args: crate::block::BonemealArgs<'_>) {
        <Self as CropBlockBase>::perform_bonemeal(self, args.world, args.position);
        let (_, state) = args.world.get_block_and_state_id(args.position);
        if StemProperties::from_state_id(state).age == 7 {
            BlockBehaviour::random_tick(
                self,
                RandomTickArgs {
                    world: args.world,
                    block: args.block,
                    state_id: state,
                    position: args.position,
                },
            );
        }
    }

    fn can_place_at(&self, args: CanPlaceAtArgs<'_>) -> bool {
        Self::can_survive(args.block, args.block_accessor, args.position)
    }

    fn get_state_for_neighbor_update(
        &self,
        args: GetStateForNeighborUpdateArgs<'_>,
    ) -> BlockStateId {
        if !Self::can_survive(args.block, args.world, args.position) {
            return Block::AIR.default_state.id;
        }
        args.state_id
    }

    fn random_tick(&self, args: RandomTickArgs<'_>) {
        if args.world.get_raw_brightness(args.position, 0) < MIN_GROWTH_LIGHT {
            return;
        }

        let f: f32 = get_available_moisture(args.world, args.position, args.block);
        if rand::rng().random_range(0..=(25.0 / f).floor() as i32) == 0 {
            let (block, state) = args.world.get_block_and_state_id(args.position);
            let props = StemProperties::from_state_id(state);
            let age = i32::from(props.age);
            if age < 7 {
                args.world.set_block_state(
                    args.position,
                    Self::state_with_age(block, state, age + 1),
                    BlockFlags::NOTIFY_LISTENERS,
                );
            } else {
                let dir = BlockDirection::random_horizontal(&mut RandomGenerator::Xoroshiro(
                    Xoroshiro::from_seed(rand::rng().random()),
                ));
                let plant_block_pos = args.position.offset(dir.to_offset());
                let plant_block_state = args.world.get_block_state(&plant_block_pos);
                let under_block: &Block = args.world.get_block(&plant_block_pos.down());
                if plant_block_state.is_air() && Self::supports_fruit(block, under_block) {
                    let attached_stem = Self::get_attached_stem(dir, block);
                    let gourd = Self::get_gourd(block);
                    args.world.set_block_state(
                        &plant_block_pos,
                        gourd.default_state.id,
                        BlockFlags::NOTIFY_ALL,
                    );
                    args.world.set_block_state(
                        args.position,
                        attached_stem,
                        BlockFlags::NOTIFY_ALL,
                    );
                }
            }
        }
    }
}

impl PlantBlockBase for StemBlock {
    fn can_plant_on_top(&self, block_accessor: &dyn BlockAccessor, pos: &BlockPos) -> bool {
        let block = block_accessor.get_block(pos);
        block.has_tag(&tag::Block::MINECRAFT_SUPPORTS_STEM_CROPS)
    }
}

impl CropBlockBase for StemBlock {}
