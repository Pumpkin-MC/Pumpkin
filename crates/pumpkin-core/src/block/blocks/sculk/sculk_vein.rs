use crate::block::blocks::vine::get_nearest_looking_directions;
use pumpkin_world::generation::feature::features::sculk::vein::VeinRules;

use crate::block::{
    BlockBehaviour, BlockIsReplacing, BlockMetadata, BonemealArgs, CanPlaceAtArgs, CanUpdateAtArgs,
    GetStateForNeighborUpdateArgs, OnPlaceArgs, is_open_shulker_box_side,
};
use pumpkin_data::fluid::Fluid;
use pumpkin_data::{
    Block, BlockDirection, BlockId, BlockState, BlockStateId,
    block_properties::GlowLichenLikeProperties,
};
use pumpkin_util::math::position::BlockPos;
use pumpkin_world::tick::TickPriority;
use pumpkin_world::world::{BlockAccessor, BlockFlags};

pub struct MultifaceBlock;

impl BlockMetadata for MultifaceBlock {
    fn ids() -> Box<[BlockId]> {
        [
            BlockId::SCULK_VEIN,
            BlockId::GLOW_LICHEN,
            BlockId::RESIN_CLUMP,
        ]
        .into()
    }
}

impl BlockBehaviour for MultifaceBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let directions = get_nearest_looking_directions(
            args.player,
            *args.position == args.place_context.clicked_pos,
            args.place_context.clicked_face,
        );
        let Some(direction) = attach_direction(args.world, args.position, args.block, directions)
        else {
            return BlockStateId::AIR;
        };
        let mut props = if let BlockIsReplacing::Itself(state) = args.replacing {
            GlowLichenLikeProperties::from_state_id(state)
        } else {
            let mut props = GlowLichenLikeProperties::default(args.block);
            props.waterlogged = args.replaces_water_source();
            props
        };
        set_face(&mut props, direction, true);
        props.to_state_id(args.block)
    }

    fn can_place_at(&self, args: CanPlaceAtArgs<'_>) -> bool {
        if args.place_context.is_some() {
            return attach_direction(
                args.block_accessor,
                args.position,
                args.block,
                BlockDirection::all(),
            )
            .is_some();
        }
        let props = GlowLichenLikeProperties::from_state_id(args.state.id);
        has_any_face(props)
            && BlockDirection::all().into_iter().all(|dir| {
                !has_face(props, dir)
                    || supports_face(
                        args.block_accessor,
                        &args.position.offset(dir.to_offset()),
                        dir,
                    )
            })
    }

    fn can_update_at(&self, args: CanUpdateAtArgs<'_>) -> bool {
        let props = GlowLichenLikeProperties::from_state_id(args.state_id);
        BlockDirection::all()
            .into_iter()
            .any(|dir| !has_face(props, dir))
    }

    fn get_state_for_neighbor_update(
        &self,
        args: GetStateForNeighborUpdateArgs<'_>,
    ) -> BlockStateId {
        let old_props = GlowLichenLikeProperties::from_state_id(args.state_id);
        if old_props.waterlogged {
            args.world.schedule_fluid_tick(
                &Fluid::WATER,
                *args.position,
                pumpkin_data::fluid::Fluid::WATER.flow.tick_delay,
                TickPriority::Normal,
            );
        }

        let mut props = old_props;
        if has_face(props, args.direction)
            && (!VeinRules::supports_face(
                BlockState::from_id(args.neighbor_state_id),
                args.direction,
            ) || is_open_shulker_box_side(
                args.world,
                args.neighbor_position,
                args.direction.opposite(),
            ))
        {
            set_face(&mut props, args.direction, false);
        }
        if has_any_face(props) {
            props.to_state_id(args.block)
        } else {
            BlockStateId::AIR
        }
    }

    fn is_valid_bonemeal_target(&self, args: BonemealArgs<'_>) -> bool {
        if args.block != &Block::GLOW_LICHEN {
            return false;
        }
        let props = GlowLichenLikeProperties::from_state_id(args.state_id);
        BlockDirection::all()
            .into_iter()
            .any(|dir| !has_face(props, dir))
    }

    fn perform_bonemeal(&self, args: BonemealArgs<'_>) {
        if args.block != &Block::GLOW_LICHEN {
            return;
        }
        let mut props = GlowLichenLikeProperties::from_state_id(args.state_id);
        for dir in BlockDirection::all() {
            if supports_face(&**args.world, &args.position.offset(dir.to_offset()), dir) {
                set_face(&mut props, dir, true);
            }
        }
        args.world.set_block_state(
            args.position,
            props.to_state_id(args.block),
            BlockFlags::NOTIFY_ALL,
        );
    }
}

fn attach_direction(
    accessor: &dyn BlockAccessor,
    pos: &BlockPos,
    block: &Block,
    directions: [BlockDirection; 6],
) -> Option<BlockDirection> {
    let (old, state) = accessor.get_block_and_state(pos);
    let existing = (old == block).then(|| GlowLichenLikeProperties::from_state_id(state.id));
    directions.into_iter().find(|&dir| {
        !existing.is_some_and(|props| has_face(props, dir))
            && supports_face(accessor, &pos.offset(dir.to_offset()), dir)
    })
}

fn supports_face(accessor: &dyn BlockAccessor, neighbor: &BlockPos, face: BlockDirection) -> bool {
    VeinRules::supports_face(accessor.get_block_state(neighbor), face)
        && !is_open_shulker_box_side(accessor, neighbor, face.opposite())
}

const fn has_any_face(props: GlowLichenLikeProperties) -> bool {
    props.up || props.down || props.north || props.south || props.east || props.west
}

const fn has_face(props: GlowLichenLikeProperties, direction: BlockDirection) -> bool {
    match direction {
        BlockDirection::Down => props.down,
        BlockDirection::Up => props.up,
        BlockDirection::North => props.north,
        BlockDirection::South => props.south,
        BlockDirection::East => props.east,
        BlockDirection::West => props.west,
    }
}

const fn set_face(props: &mut GlowLichenLikeProperties, direction: BlockDirection, value: bool) {
    match direction {
        BlockDirection::Down => props.down = value,
        BlockDirection::Up => props.up = value,
        BlockDirection::North => props.north = value,
        BlockDirection::South => props.south = value,
        BlockDirection::West => props.west = value,
        BlockDirection::East => props.east = value,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{block::roll_loot, test_support::TestWorld, world::loot::LootContextParameters};
    use pumpkin_data::{Enchantment, item::Item, item_stack::ItemStack};
    use pumpkin_world::chunk::ChunkData;

    #[tokio::test]
    async fn sculk_vein_uses_free_supported_faces_and_drops_one_per_face() {
        let world = TestWorld::new();
        let pos = BlockPos::new(8, 64, 8);
        world
            .level
            .loaded_chunks
            .insert(pos.chunk_position(), ChunkData::empty_sync(0, 0));
        let vein = &Block::SCULK_VEIN;
        world.set_block_state(
            &pos.down(),
            Block::STONE.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        world.set_block_state(
            &pos.north(),
            Block::AZALEA_LEAVES.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        let down = VeinRules::with_face(vein.default_state.id, BlockDirection::Down, true);
        world.set_block_state(&pos, down, BlockFlags::NOTIFY_ALL);
        assert_eq!(
            attach_direction(world.as_ref(), &pos, vein, BlockDirection::all()),
            Some(BlockDirection::North)
        );
        let state = VeinRules::with_face(down, BlockDirection::North, true);
        world.set_block_state(&pos, state, BlockFlags::NOTIFY_ALL);
        let mut params = LootContextParameters {
            block_state: Some(state.to_state()),
            ..Default::default()
        };
        assert!(roll_loot(&world, vein, &params).is_empty());
        let mut tool = ItemStack::new(1, &Item::DIAMOND_HOE);
        tool.add_enchantment(&Enchantment::SILK_TOUCH, 1);
        params.tool = Some(tool);
        let drops = roll_loot(&world, vein, &params);
        assert_eq!(drops.len(), 1);
        assert_eq!(drops[0].item_count, 2);
        world.set_block_state(&pos.north(), BlockStateId::AIR, BlockFlags::NOTIFY_ALL);
        assert_eq!(world.get_block_state_id(&pos), down);
        world.set_block_state(&pos.down(), BlockStateId::AIR, BlockFlags::NOTIFY_ALL);
        assert_eq!(world.get_block_state_id(&pos), BlockStateId::AIR);
    }
}
