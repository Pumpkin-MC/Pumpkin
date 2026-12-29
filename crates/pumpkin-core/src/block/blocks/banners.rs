use crate::block::{
    BlockBehaviour, CanPlaceAtArgs, GetStateForNeighborUpdateArgs, OnPlaceArgs,
    blocks::vine::get_nearest_looking_directions,
};
use crate::entity::EntityBase;
use pumpkin_data::block_properties::{
    BannerProperties, BlockProperties, WhiteWallBannerProperties,
};
use pumpkin_data::{Block, BlockDirection, BlockId, BlockStateId, HorizontalFacingExt, tag};
use pumpkin_macros::pumpkin_block_from_tag;
use pumpkin_util::math::position::BlockPos;
use pumpkin_world::world::BlockAccessor;

#[pumpkin_block_from_tag("minecraft:banners")]
pub struct BannerBlock;

fn support_direction(block: &Block, state: BlockStateId) -> BlockDirection {
    if BannerProperties::handles_block_id(block.id) {
        BlockDirection::Down
    } else {
        WhiteWallBannerProperties::from_state_id(state)
            .facing
            .to_block_direction()
            .opposite()
    }
}

fn supported(world: &dyn BlockAccessor, pos: &BlockPos, direction: BlockDirection) -> bool {
    world
        .get_block_state(&pos.offset(direction.to_offset()))
        .is_solid()
}

impl BlockBehaviour for BannerBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let directions = get_nearest_looking_directions(
            args.player,
            *args.position == args.place_context.clicked_pos,
            args.place_context.clicked_face,
        );
        // StandingAndWallBlockItem tries the same wall state at every horizontal slot.
        let wall = directions.iter().find_map(|direction| {
            let facing = direction.opposite().to_horizontal_facing()?;
            if !supported(args.world, args.position, *direction) {
                return None;
            }
            let block = tag::Block::MINECRAFT_BANNERS
                .built_in_ids()
                .iter()
                .filter_map(|&id| BlockId::new(id))
                .map(BlockId::to_block)
                .find(|block| {
                    block.item_id == args.block.item_id
                        && !BannerProperties::handles_block_id(block.id)
                })?;
            Some(WhiteWallBannerProperties { facing }.to_state_id(block))
        });
        for direction in directions {
            match direction {
                BlockDirection::Up => {}
                BlockDirection::Down => {
                    if supported(args.world, args.position, direction) {
                        let yaw = args.player.get_entity().yaw.load() + 180.0;
                        let rotation =
                            ((f64::from(yaw * (16.0 / 360.0)) + 0.5).floor() as i32 & 15) as u8;
                        return BannerProperties { rotation }.to_state_id(args.block);
                    }
                }
                _ => {
                    if let Some(state) = wall {
                        return state;
                    }
                }
            }
        }
        Block::AIR.default_state.id
    }

    fn can_place_at(&self, args: CanPlaceAtArgs<'_>) -> bool {
        // Player placement checks the standing item's default state before on_place.
        if args.player.is_some() {
            return BlockDirection::all().into_iter().any(|dir| {
                dir != BlockDirection::Up && supported(args.block_accessor, args.position, dir)
            });
        }
        supported(
            args.block_accessor,
            args.position,
            support_direction(args.block, args.state.id),
        )
    }

    fn get_state_for_neighbor_update(
        &self,
        args: GetStateForNeighborUpdateArgs<'_>,
    ) -> BlockStateId {
        let direction = support_direction(args.block, args.state_id);
        if args.direction == direction && !supported(args.world, args.position, direction) {
            return Block::AIR.default_state.id;
        }
        args.state_id
    }
}
