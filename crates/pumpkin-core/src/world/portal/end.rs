use std::sync::Arc;

use pumpkin_data::{Block, BlockDirection, world::WorldEvent};
use pumpkin_util::math::{position::BlockPos, vector3::Vector3};
use pumpkin_world::world::BlockFlags;

use crate::world::World;

type EndPortalFrameProperties = pumpkin_data::block_properties::EndPortalFrameLikeProperties;

pub struct EndPortal;

impl EndPortal {
    pub fn get_new_portal(world: &Arc<World>, pos: BlockPos) {
        let (block, state) = world.get_block_and_state_id(&pos);
        if block != &Block::END_PORTAL_FRAME {
            return;
        }
        let facing = EndPortalFrameProperties::from_state_id(state).facing;
        let middle = pos.offset_dir(facing.to_offset(), 2);
        // The clicked frame can be any of the three on its side. Corners are wildcards.
        for offset in -1..=1 {
            let center = middle.offset_dir(facing.rotate_clockwise().to_offset(), offset);
            if Self::is_valid_portal(world, center) {
                Self::create_portal(world, center);
                return;
            }
        }
    }

    fn is_valid_portal(world: &World, center: BlockPos) -> bool {
        BlockDirection::horizontal().into_iter().all(|dir| {
            let side = center.offset_dir(dir.to_offset(), 2);
            (-1..=1).all(|offset| {
                let pos = side.offset_dir(dir.rotate_clockwise().to_offset(), offset);
                let (block, state) = world.get_block_and_state_id(&pos);
                if block != &Block::END_PORTAL_FRAME {
                    return false;
                }
                let frame = EndPortalFrameProperties::from_state_id(state);
                frame.eye && frame.facing == dir.to_facing().opposite()
            })
        })
    }

    pub(super) const END_SPAWN_POINT: BlockPos = BlockPos::new(100, 50, 0);

    pub(crate) fn create_platform(world: &Arc<World>) {
        let origin = Self::END_SPAWN_POINT.add(0, -1, 0);
        for z in -2..=2 {
            for x in -2..=2 {
                for y in -1..=2 {
                    let pos = origin.add(x, y, z);
                    let block = if y == -1 {
                        &Block::OBSIDIAN
                    } else {
                        &Block::AIR
                    };
                    if world.get_block(&pos) != block {
                        Self::replace(world, pos, block, BlockFlags::NOTIFY_ALL);
                    }
                }
            }
        }
    }

    fn replace(world: &Arc<World>, pos: BlockPos, block: &Block, flags: BlockFlags) {
        if !world.get_block_state(&pos).is_air()
            && world
                .break_block(&pos, None, BlockFlags::NOTIFY_ALL)
                .is_none()
        {
            return;
        }
        world.set_block_state(&pos, block.default_state.id, flags);
    }

    fn create_portal(world: &Arc<World>, pos: BlockPos) {
        for x in -1..=1 {
            for z in -1..=1 {
                Self::replace(
                    world,
                    pos.offset(Vector3::new(x, 0, z)),
                    &Block::END_PORTAL,
                    BlockFlags::NOTIFY_LISTENERS,
                );
            }
        }

        world.sync_global_world_event(WorldEvent::SoundEndPortalSpawn, pos, 0);
    }
}
