//! Places the End exit podium structure (the beacon-like structure at (0, y, 0)).
//!
//! `active = false` = inactive podium: bedrock rim + air centre, placed before the dragon is killed.
//! `active = true` = active podium: bedrock rim + `END_PORTAL` tiles in the centre, placed after kill.

use std::sync::Arc;

use pumpkin_data::{
    Block,
    block_properties::{HorizontalFacing, WallTorchLikeProperties},
};
use pumpkin_util::math::position::BlockPos;
use pumpkin_world::world::BlockFlags;

use crate::world::World;

pub const PODIUM_RADIUS: i32 = 4;
pub const PODIUM_PILLAR_HEIGHT: i32 = 4;
pub const RIM_RADIUS: i32 = 1;
const INTERIOR_RADIUS: f64 = 2.5;
pub const CORNER_ROUNDING: f32 = 0.5;
pub const END_PODIUM_LOCATION: BlockPos = BlockPos::new(0, 0, 0);

#[must_use]
pub const fn get_location(offset: BlockPos) -> BlockPos {
    BlockPos::new(
        END_PODIUM_LOCATION.0.x + offset.0.x,
        END_PODIUM_LOCATION.0.y + offset.0.y,
        END_PODIUM_LOCATION.0.z + offset.0.z,
    )
}

pub(in crate::world) fn is_active(world: &World, origin: BlockPos) -> bool {
    let radius = INTERIOR_RADIUS as i32;
    BlockPos::between_closed(
        origin.add(-radius, 0, -radius),
        origin.add(radius, 0, radius),
    )
    .any(|tile| {
        tile != origin
            && f64::from(tile.0.squared_distance_to_vec(&origin.0))
                < INTERIOR_RADIUS * INTERIOR_RADIUS
            && world.get_block(&tile) == &Block::END_PORTAL
    })
}

fn set_block(world: &Arc<World>, pos: &BlockPos, block: &Block) {
    world.set_block_state(pos, block.default_state.id, BlockFlags::NOTIFY_LISTENERS);
}

/// Place the podium structure centred on `origin` into `world`.
pub fn place(world: &Arc<World>, origin: BlockPos, active: bool) {
    let ox = origin.0.x;
    let oy = origin.0.y;
    let oz = origin.0.z;

    // The pillar and torches revisit cells cleared during the first pass.
    let mut protected = Vec::new();
    let mut drop_previous_and_set_block = |pos: &BlockPos, block: &Block| {
        let (previous, state) = world.get_block_and_state(pos);
        if previous == block {
            return;
        }
        if !state.is_air()
            && world
                .break_block_if_state(pos, state.id, BlockFlags::NOTIFY_ALL, None)
                .is_none()
        {
            protected.push(*pos);
            return;
        }
        set_block(world, pos, block);
    };

    for y in (oy - 1)..=(oy + 32) {
        for x in (ox - 4)..=(ox + 4) {
            for z in (oz - 4)..=(oz + 4) {
                let dx = (x - ox) as f64;
                let dy = (y - oy) as f64;
                let dz = (z - oz) as f64;
                let dist_sq = dx * dx + dy * dy + dz * dz;

                let closer_than_2_5 = dist_sq < INTERIOR_RADIUS * INTERIOR_RADIUS;
                let closer_than_3_5 = dist_sq < 3.5 * 3.5;

                if closer_than_2_5 || closer_than_3_5 {
                    let pos = BlockPos::new(x, y, z);
                    if y < oy {
                        if closer_than_2_5 {
                            set_block(world, &pos, &Block::BEDROCK);
                        } else if active {
                            drop_previous_and_set_block(&pos, &Block::END_STONE);
                        } else {
                            set_block(world, &pos, &Block::END_STONE);
                        }
                    } else if y > oy {
                        if active {
                            drop_previous_and_set_block(&pos, &Block::AIR);
                        } else {
                            set_block(world, &pos, &Block::AIR);
                        }
                    } else if !closer_than_2_5 {
                        set_block(world, &pos, &Block::BEDROCK);
                    } else if active {
                        drop_previous_and_set_block(&pos, &Block::END_PORTAL);
                    } else {
                        set_block(world, &pos, &Block::AIR);
                    }
                }
            }
        }
    }

    for y in 0..4 {
        let pos = BlockPos::new(ox, oy + y, oz);
        if !protected.contains(&pos) {
            set_block(world, &pos, &Block::BEDROCK);
        }
    }

    let center_of_pillar_y = oy + 2;
    for (dx, dz, facing) in [
        (0i32, -1i32, HorizontalFacing::North),
        (0, 1, HorizontalFacing::South),
        (-1, 0, HorizontalFacing::West),
        (1, 0, HorizontalFacing::East),
    ] {
        let pos = BlockPos::new(ox + dx, center_of_pillar_y, oz + dz);
        if protected.contains(&pos) {
            continue;
        }
        let props = WallTorchLikeProperties { facing };
        let state_id = props.to_state_id(&Block::WALL_TORCH);
        world.set_block_state(&pos, state_id, BlockFlags::NOTIFY_LISTENERS);
    }
}
