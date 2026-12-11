use std::sync::Arc;

use pumpkin_data::{
    Block, BlockDirection, BlockId, BlockStateId, FacingExt,
    block_properties::IceCrystalLikeProperties, fluid::Fluid, sound::Sound, sound::SoundCategory,
};
use pumpkin_macros::pumpkin_block;
use pumpkin_util::math::position::BlockPos;
use pumpkin_world::{tick::TickPriority, world::BlockFlags};
use rand::RngExt;

use crate::block::{
    BlockBehaviour, BlockMetadata, CanPlaceAtArgs, GetStateForNeighborUpdateArgs, OnPlaceArgs,
    OnProjectileHitArgs, RandomTickArgs, blocks::abstract_wall_mounting::WallMountedBlock,
};
use crate::world::World;

const ALL_DIRECTIONS: [BlockDirection; 6] = [
    BlockDirection::Down,
    BlockDirection::Up,
    BlockDirection::North,
    BlockDirection::South,
    BlockDirection::West,
    BlockDirection::East,
];

fn play_projectile_hit_chime(world: &Arc<World>, pos: &BlockPos) {
    let pitch = 0.5 + rand::rng().random::<f32>() * 1.2;
    world.play_sound_raw(
        Sound::BlockAmethystBlockChime as u16,
        SoundCategory::Blocks,
        &pos.to_centered_f64(),
        1.0,
        pitch,
    );
}

#[pumpkin_block("minecraft:amethyst_block")]
pub struct AmethystBlock;

impl BlockBehaviour for AmethystBlock {
    fn on_projectile_hit(&self, args: OnProjectileHitArgs<'_>) {
        play_projectile_hit_chime(args.world, args.position);
    }
}

pub struct AmethystClusterBlock;

impl BlockMetadata for AmethystClusterBlock {
    fn ids() -> Box<[BlockId]> {
        [
            BlockId::SMALL_AMETHYST_BUD,
            BlockId::MEDIUM_AMETHYST_BUD,
            BlockId::LARGE_AMETHYST_BUD,
            BlockId::AMETHYST_CLUSTER,
            BlockId::ICE_CRYSTAL,
        ]
        .into()
    }
}

impl BlockBehaviour for AmethystClusterBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let mut props = IceCrystalLikeProperties::from_state_id(args.block.default_state.id);
        props.facing = args.direction.opposite().to_facing();
        props.waterlogged = args.replacing.water_source();
        props.to_state_id(args.block)
    }

    fn can_place_at(&self, args: CanPlaceAtArgs<'_>) -> bool {
        // Use the provided direction, or fallback to the current state's support direction if missing
        let direction = args
            .direction
            .unwrap_or_else(|| self.get_direction(args.state.id, args.block).opposite());

        WallMountedBlock::can_place_at(self, args.block_accessor, args.position, direction)
    }

    fn get_state_for_neighbor_update(
        &self,
        args: GetStateForNeighborUpdateArgs<'_>,
    ) -> BlockStateId {
        let props = IceCrystalLikeProperties::from_state_id(args.state_id);
        if props.waterlogged {
            args.world.schedule_fluid_tick(
                &Fluid::WATER,
                *args.position,
                pumpkin_data::fluid::Fluid::WATER.flow.tick_delay,
                TickPriority::Normal,
            );
        }
        WallMountedBlock::get_state_for_neighbor_update(self, args)
    }

    fn on_projectile_hit(&self, args: OnProjectileHitArgs<'_>) {
        if args.block != &Block::ICE_CRYSTAL {
            play_projectile_hit_chime(args.world, args.position);
        }
    }
}

impl WallMountedBlock for AmethystClusterBlock {
    fn get_direction(&self, state_id: BlockStateId, _block: &Block) -> BlockDirection {
        let props = IceCrystalLikeProperties::from_state_id(state_id);
        props.facing.to_block_direction()
    }
}

#[pumpkin_block("minecraft:budding_amethyst")]
pub struct BuddingAmethystBlock;

impl BlockBehaviour for BuddingAmethystBlock {
    fn on_projectile_hit(&self, args: OnProjectileHitArgs<'_>) {
        play_projectile_hit_chime(args.world, args.position);
    }

    fn random_tick(&self, args: RandomTickArgs<'_>) {
        if rand::rng().random_range(0..5) == 0 {
            let grow_direction = {
                let mut rng = rand::rng();
                ALL_DIRECTIONS[rng.random_range(0..ALL_DIRECTIONS.len())]
            };
            let grow_pos = args.position.offset(grow_direction.to_offset());
            let (relative_block, relative_state) = args.world.get_block_and_state(&grow_pos);
            let relative_state_id = relative_state.id;

            let next_stage_and_water =
                if can_cluster_grow_at_state(relative_block, relative_state_id) {
                    Some((&Block::SMALL_AMETHYST_BUD, relative_block == &Block::WATER))
                } else if relative_block == &Block::SMALL_AMETHYST_BUD {
                    let props = IceCrystalLikeProperties::from_state_id(relative_state_id);
                    (props.facing == grow_direction.to_facing())
                        .then_some((&Block::MEDIUM_AMETHYST_BUD, props.waterlogged))
                } else if relative_block == &Block::MEDIUM_AMETHYST_BUD {
                    let props = IceCrystalLikeProperties::from_state_id(relative_state_id);
                    (props.facing == grow_direction.to_facing())
                        .then_some((&Block::LARGE_AMETHYST_BUD, props.waterlogged))
                } else if relative_block == &Block::LARGE_AMETHYST_BUD {
                    let props = IceCrystalLikeProperties::from_state_id(relative_state_id);
                    (props.facing == grow_direction.to_facing())
                        .then_some((&Block::AMETHYST_CLUSTER, props.waterlogged))
                } else {
                    None
                };

            if let Some((next_stage, waterlogged)) = next_stage_and_water {
                let mut target_props = IceCrystalLikeProperties::default(next_stage);
                target_props.facing = grow_direction.to_facing();
                target_props.waterlogged = waterlogged;
                let target_state_id = target_props.to_state_id(next_stage);
                args.world
                    .set_block_state(&grow_pos, target_state_id, BlockFlags::NOTIFY_ALL);
            }
        }
    }
}

#[must_use]
pub fn can_cluster_grow_at_state(block: &Block, state_id: BlockStateId) -> bool {
    block.default_state.is_air()
        || (block == &Block::WATER && state_id == Block::WATER.default_state.id)
}
