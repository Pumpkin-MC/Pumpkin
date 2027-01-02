use std::sync::Arc;

use pumpkin_data::{Block, BlockDirection, entity::EntityType, fluid::Fluid, world::WorldEvent};
use pumpkin_util::{
    GameMode,
    math::{position::BlockPos, vector3::Vector3},
};
use pumpkin_world::{chunk::ChunkHeightmapType, world::BlockFlags};
use rand::RngExt;

use crate::block::is_open_shulker_box_side;
use crate::entity::Entity;
use crate::world::World;

type EndPortalFrameProperties = pumpkin_data::block_properties::EndPortalFrameLikeProperties;

pub struct EndPortal;

impl EndPortal {
    pub fn get_new_portal(world: &Arc<World>, pos: BlockPos) {
        if let Some(origin) = Self::find_portal(world, pos) {
            // EnderEyeItem uses the match origin even for a rotated pattern.
            Self::create_portal(world, origin.add(-2, 0, -2));
        }
    }

    fn find_portal(world: &World, pos: BlockPos) -> Option<BlockPos> {
        use pumpkin_data::block_properties::HorizontalFacing::{East, North, South, West};

        // BlockPattern.find visits candidate origins in X, Y, Z order. Only the
        // twelve edge frames matter, and their facings are absolute.
        let mut cache = rustc_hash::FxHashMap::default();
        let mut facing = |at: BlockPos| {
            *cache.entry(at).or_insert_with(|| {
                let state = world.get_block_state_id_if_loaded(&at)?;
                if state.to_block() != &Block::END_PORTAL_FRAME {
                    return None;
                }
                let frame = EndPortalFrameProperties::from_state_id(state);
                frame.eye.then_some(frame.facing)
            })
        };
        for origin in BlockPos::between_closed(pos, pos.add(4, 4, 4)) {
            for forward in BlockDirection::all() {
                for up in BlockDirection::all() {
                    if forward == up || forward == up.opposite() {
                        continue;
                    }
                    let right = forward.to_offset().cross(&up.to_offset());
                    let down = up.opposite().to_offset();
                    let at = |x, y| origin.offset_dir(right, x).offset_dir(down, y);
                    if (1..=3).all(|i| {
                        facing(at(0, i)) == Some(West)
                            && facing(at(4, i)) == Some(East)
                            && facing(at(i, 0)) == Some(North)
                            && facing(at(i, 4)) == Some(South)
                    }) {
                        return Some(origin);
                    }
                }
            }
        }
        None
    }

    // PlayerSpawnFinder.findSpawn, used when returning without a valid personal spawn.
    pub(super) async fn find_player_spawn(world: &World, spawn: BlockPos) -> Option<BlockPos> {
        const ABSOLUTE_MAX_ATTEMPTS: i32 = 1024;
        let mode = world
            .server
            .upgrade()?
            .defaultgamemode
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .gamemode;
        if mode == GameMode::Spectator {
            return Some(spawn);
        }
        if mode != GameMode::Adventure {
            let border = world
                .worldborder
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get_distance_to_border(f64::from(spawn.0.x), f64::from(spawn.0.z))
                .floor() as i32;
            let radius = if border <= 1 {
                1
            } else {
                world
                    .level_info
                    .load()
                    .game_rules
                    .respawn_radius
                    .clamp(0, i64::from(border)) as i32
            };
            let side = radius * 2 + 1;
            let count = side.saturating_mul(side).min(ABSOLUTE_MAX_ATTEMPTS);
            let step = if count <= 16 { count - 1 } else { 17 };
            let offset = rand::rng().random_range(0..count);
            for index in 0..count {
                let value = (offset + step * index) % count;
                let x = spawn.0.x + value % side - radius;
                let z = spawn.0.z + value / side - radius;
                let chunk = BlockPos::new(x, 0, z).chunk_position();
                world.level.try_get_or_fetch_chunk(chunk, |_| ()).await?;
                if let Some(pos) = Self::level_respawn_pos(world, x, z)
                    && Self::clear_for_player(world, pos)
                {
                    return Some(pos);
                }
            }
        }

        world
            .level
            .try_get_or_fetch_chunk(spawn.chunk_position(), |_| ())
            .await?;
        let mut pos = spawn;
        while pos.0.y < world.get_top_y() && !Self::clear_for_player(world, pos) {
            pos = pos.up();
        }
        while pos.0.y > world.min_y + 1 && Self::clear_for_player(world, pos.down()) {
            pos = pos.down();
        }
        Some(pos)
    }

    fn clear_for_player(world: &World, pos: BlockPos) -> bool {
        let player = &EntityType::PLAYER;
        let bounds =
            Entity::make_bounding_box(player, pos.to_f64(), &Entity::type_dimensions(player));
        world.is_space_empty(bounds)
            && !world.contains_any_liquid(bounds)
            && world.no_entity_collision(None, bounds)
    }

    fn level_respawn_pos(world: &World, x: i32, z: i32) -> Option<BlockPos> {
        // ChunkGenerator.getSpawnHeight for ceiling dimensions.
        const DEFAULT_SPAWN_HEIGHT: i32 = 64;
        let top = if world.dimension.has_ceiling {
            DEFAULT_SPAWN_HEIGHT
        } else {
            world.get_heightmap_height(ChunkHeightmapType::MotionBlocking, x, z)
        };
        if top < world.min_y {
            return None;
        }
        let surface = world.get_heightmap_height(ChunkHeightmapType::WorldSurface, x, z);
        if surface <= top {
            // Pumpkin doesn't store OCEAN_FLOOR. Its predicate on the surface
            // block tells us whether the two heights differ.
            let state = world.get_block_state(&BlockPos::new(x, surface, z));
            if surface >= world.min_y
                && !pumpkin_data::block_properties::blocks_movement(state, state.id.to_block_id())
            {
                return None;
            }
        }
        for y in (world.min_y..=top + 1).rev() {
            let pos = BlockPos::new(x, y, z);
            let state = world.get_block_state(&pos);
            if Fluid::of_block_state(state.id) != &Fluid::EMPTY {
                break;
            }
            if state.is_collision_face_full(BlockDirection::Up)
                && !is_open_shulker_box_side(world, &pos, BlockDirection::Up)
            {
                return Some(pos.up());
            }
        }
        None
    }

    pub(super) const END_SPAWN_POINT: BlockPos = BlockPos::new(100, 50, 0);

    pub(crate) fn create_platform(world: &Arc<World>) -> bool {
        let mut complete = true;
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
                        complete &= Self::replace(world, pos, block, BlockFlags::NOTIFY_ALL);
                    }
                }
            }
        }
        complete
    }

    fn replace(world: &Arc<World>, pos: BlockPos, block: &Block, flags: BlockFlags) -> bool {
        if !world.get_block_state(&pos).is_air()
            && world
                .break_block(&pos, None, BlockFlags::NOTIFY_ALL)
                .is_none()
        {
            return false;
        }
        world.set_block_state(&pos, block.default_state.id, flags);
        true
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

        if BlockPos::between_closed(pos.add(-1, 0, -1), pos.add(1, 0, 1))
            .all(|at| world.get_block(&at) == &Block::END_PORTAL)
        {
            world.sync_global_world_event(WorldEvent::SoundEndPortalSpawn, pos, 0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TestServer;
    use pumpkin_data::block_properties::HorizontalFacing::{East, North, South, West};
    use pumpkin_data::dimension::Dimension;
    use pumpkin_data::game_rules::{GameRule, GameRuleValue};
    use pumpkin_world::chunk::ChunkData;

    #[tokio::test]
    async fn portal_search_includes_corner_and_rejects_a_reversed_frame()
    -> Result<(), Box<dyn std::error::Error>> {
        let server = TestServer::new();
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let corner = BlockPos::new(4, 64, 4);
        world
            .level
            .loaded_chunks
            .insert(corner.chunk_position(), ChunkData::empty_sync(0, 0));
        let frame = |x, z, facing| {
            let state = EndPortalFrameProperties { eye: true, facing };
            world.set_block_state(
                &corner.add(x, 0, z),
                state.to_state_id(&Block::END_PORTAL_FRAME),
                BlockFlags::empty(),
            );
        };
        for i in 1..=3 {
            frame(0, i, East);
            frame(4, i, West);
            frame(i, 0, South);
            frame(i, 4, North);
        }
        frame(0, 0, West);
        frame(4, 2, East);
        assert_eq!(EndPortal::find_portal(&world, corner), None);
        frame(4, 2, West);
        assert_eq!(
            EndPortal::find_portal(&world, corner),
            Some(corner.add(4, 0, 4))
        );
        Ok(())
    }

    #[tokio::test]
    async fn end_portal_return_searches_for_a_dry_floor_inside_respawn_radius()
    -> Result<(), Box<dyn std::error::Error>> {
        let server = TestServer::new();
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let spawn = BlockPos::new(8, 70, 8);
        world
            .level
            .loaded_chunks
            .insert(spawn.chunk_position(), ChunkData::empty_sync(0, 0));
        world.set_game_rule(&GameRule::RespawnRadius, GameRuleValue::Int(1));
        world.set_block_state(
            &spawn.down(),
            Block::STONE.default_state.id,
            BlockFlags::empty(),
        );
        world.set_block_state(&spawn, Block::WATER.default_state.id, BlockFlags::empty());
        let floor = spawn.add(-1, -3, 1);
        world.set_block_state(&floor, Block::STONE.default_state.id, BlockFlags::empty());
        assert_eq!(
            EndPortal::find_player_spawn(&world, spawn).await,
            Some(floor.up())
        );
        world.set_game_rule(&GameRule::RespawnRadius, GameRuleValue::Int(0));
        assert_eq!(
            EndPortal::find_player_spawn(&world, spawn).await,
            Some(spawn.up())
        );
        Ok(())
    }
}
