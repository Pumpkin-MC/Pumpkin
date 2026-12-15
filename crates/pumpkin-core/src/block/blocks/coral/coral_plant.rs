use pumpkin_data::{
    BlockDirection, BlockId, BlockStateId, block_properties::MangroveRootsLikeProperties,
    fluid::Fluid, tag,
};
use pumpkin_world::tick::TickPriority;
use pumpkin_world::world::BlockFlags;

use crate::block::{
    BlockBehaviour, BlockMetadata, CanPlaceAtArgs, GetStateForNeighborUpdateArgs, OnPlaceArgs,
    OnScheduledTickArgs, PlacedArgs,
    blocks::coral::{is_dead_coral, scan_for_water, try_schedule_die_tick},
};
pub struct CoralPlantBlock;
impl BlockMetadata for CoralPlantBlock {
    fn ids() -> Box<[BlockId]> {
        let alive_plants = tag::Block::MINECRAFT_CORAL_PLANTS.built_in_ids();
        let mut plants = Vec::new();
        for alive_plant_id in alive_plants {
            let block_id = BlockId::new_or_air(*alive_plant_id);
            plants.push(block_id);
            plants.push(get_dead_type(block_id).unwrap_or_default());
        }
        plants.into()
    }
}
pub type CoralPlantLikeProperties = MangroveRootsLikeProperties;

impl BlockBehaviour for CoralPlantBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let mut props = CoralPlantLikeProperties::default(args.block);
        props.waterlogged = args.replacing.water_source();
        props.to_state_id(args.block)
    }
    fn placed(&self, args: PlacedArgs<'_>) {
        let props = CoralPlantLikeProperties::from_state_id(args.state_id);
        if !props.waterlogged
            && !scan_for_water(args.world, args.position)
            && !is_dead_coral(args.block)
        {
            try_schedule_die_tick(args.block, args.world, args.position);
        }
    }
    fn on_scheduled_tick(&self, args: OnScheduledTickArgs<'_>) {
        let current_state = args.world.get_block_state(args.position);
        let mut props = CoralPlantLikeProperties::from_state_id(current_state.id);
        if !props.waterlogged
            && !scan_for_water(args.world, args.position)
            && !is_dead_coral(args.block)
        {
            props.waterlogged = false;
            let dead_block_state_id =
                props.to_state_id(get_dead_type(args.block.id).unwrap_or_default().to_block());
            args.world
                .set_block_state(args.position, dead_block_state_id, BlockFlags::NOTIFY_ALL);
        }
    }
    fn can_place_at(&self, args: CanPlaceAtArgs<'_>) -> bool {
        let support_block = args.block_accessor.get_block_state(&args.position.down());
        support_block.is_side_solid(BlockDirection::Up)
    }

    fn get_state_for_neighbor_update(
        &self,
        args: GetStateForNeighborUpdateArgs<'_>,
    ) -> BlockStateId {
        if args.direction == BlockDirection::Down {
            let support_block = args.world.get_block_state(&args.position.down());
            if !support_block.is_side_solid(BlockDirection::Up) {
                return BlockStateId::AIR;
            }
        }
        let props = CoralPlantLikeProperties::from_state_id(args.state_id);
        if !is_dead_coral(args.block)
            && !props.waterlogged
            && !scan_for_water(args.world, args.position)
        {
            try_schedule_die_tick(args.block, args.world, args.position);
        }
        if props.waterlogged {
            args.world.schedule_fluid_tick(
                &Fluid::WATER,
                *args.position,
                pumpkin_data::fluid::Fluid::WATER.flow.tick_delay,
                TickPriority::Normal,
            );
        }
        args.state_id
    }
}
const fn get_dead_type(id: BlockId) -> Option<BlockId> {
    match id {
        BlockId::BRAIN_CORAL => Some(BlockId::DEAD_BRAIN_CORAL),
        BlockId::BUBBLE_CORAL => Some(BlockId::DEAD_BUBBLE_CORAL),
        BlockId::FIRE_CORAL => Some(BlockId::DEAD_FIRE_CORAL),
        BlockId::HORN_CORAL => Some(BlockId::DEAD_HORN_CORAL),
        BlockId::TUBE_CORAL => Some(BlockId::DEAD_TUBE_CORAL),
        _ => None,
    }
}
