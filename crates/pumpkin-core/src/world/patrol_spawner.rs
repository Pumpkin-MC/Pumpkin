use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering::Relaxed};

use pumpkin_data::entity::EntityType;
use pumpkin_data::environment_attribute::EnvironmentAttribute;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_world::chunk::ChunkHeightmapType;
use rand::RngExt;
use uuid::Uuid;

use crate::entity::EntityBase;
use crate::entity::mob::equipment::RegionalDifficulty;
use crate::entity::mob::spawn::{EntitySpawnReason, finalize_spawn};
use crate::entity::r#type::{check_spawn_rules, from_type};
use crate::world::World;
use crate::world::natural_spawner::is_valid_empty_spawn_block;

const BASE_COOLDOWN_TICKS: i32 = 12_000;
const EXTRA_COOLDOWN_TICKS: i32 = 1_200;
const MIN_SKY_DARKEN_FOR_DARK: i32 = 4;
const VILLAGE_EXCLUSION_SECTIONS: i32 = 2;
const SPAWN_OFFSET_MIN: i32 = 24;
const SPAWN_OFFSET_RANGE: i32 = 24;
const CHUNK_CHECK_RADIUS: i32 = 10;

/// Vanilla `net.minecraft.world.level.levelgen.PatrolSpawner`.
pub struct PatrolSpawner {
    next_tick: AtomicI32,
}

impl Default for PatrolSpawner {
    fn default() -> Self {
        Self {
            next_tick: AtomicI32::new(BASE_COOLDOWN_TICKS),
        }
    }
}

impl PatrolSpawner {
    pub fn tick(&self, world: &Arc<World>, spawn_enemies: bool) {
        if !spawn_enemies || !world.level_info.load().game_rules.spawn_patrols {
            return;
        }
        let mut rng = rand::rng();
        if self.next_tick.fetch_sub(1, Relaxed) - 1 > 0 {
            return;
        }
        self.next_tick.fetch_add(
            BASE_COOLDOWN_TICKS + rng.random_range(0..EXTRA_COOLDOWN_TICKS),
            Relaxed,
        );

        // Vanilla `isBrightOutside()`: sky darken < 4.
        if world.get_sky_darken() >= MIN_SKY_DARKEN_FOR_DARK {
            return;
        }
        if rng.random_range(0..5) != 0 {
            return;
        }

        let players = world.players.load();
        if players.is_empty() {
            return;
        }
        let player = &players[rng.random_range(0..players.len())];
        if player.is_spectator() {
            return;
        }
        let player_pos = player.get_entity().block_pos.load();
        if world.is_close_to_village(&player_pos, VILLAGE_EXCLUSION_SECTIONS) {
            return;
        }

        let dx = (SPAWN_OFFSET_MIN + rng.random_range(0..SPAWN_OFFSET_RANGE))
            * if rng.random::<bool>() { -1 } else { 1 };
        let dz = (SPAWN_OFFSET_MIN + rng.random_range(0..SPAWN_OFFSET_RANGE))
            * if rng.random::<bool>() { -1 } else { 1 };
        let mut x = player_pos.0.x.saturating_add(dx);
        let mut z = player_pos.0.z.saturating_add(dz);

        if !world.has_chunks_at(
            x - CHUNK_CHECK_RADIUS,
            z - CHUNK_CHECK_RADIUS,
            x + CHUNK_CHECK_RADIUS,
            z + CHUNK_CHECK_RADIUS,
        ) {
            return;
        }

        let initial_y =
            world.get_heightmap_height(ChunkHeightmapType::MotionBlockingNoLeaves, x, z) + 1;
        let initial_pos = BlockPos::new(x, initial_y, z);
        if !world.environment_attributes().get_value_bool(
            EnvironmentAttribute::GameplayCanPillagerPatrolSpawn,
            &initial_pos,
        ) {
            return;
        }

        let difficulty = RegionalDifficulty::at(world, initial_pos.to_f64());
        let group_size = difficulty.effective_difficulty.ceil() as i32 + 1;

        for i in 0..group_size {
            let y =
                world.get_heightmap_height(ChunkHeightmapType::MotionBlockingNoLeaves, x, z) + 1;
            let spawn_block = BlockPos::new(x, y, z);
            if i == 0 {
                if !Self::spawn_patrol_member(world, spawn_block, true) {
                    break;
                }
            } else {
                Self::spawn_patrol_member(world, spawn_block, false);
            }
            x += rng.random_range(0..5) - rng.random_range(0..5);
            z += rng.random_range(0..5) - rng.random_range(0..5);
        }
    }

    fn spawn_patrol_member(world: &Arc<World>, pos: BlockPos, is_leader: bool) -> bool {
        if !world.has_chunks_at(pos.0.x, pos.0.z, pos.0.x, pos.0.z) {
            return false;
        }
        let state = world.get_block_state(&pos);
        if !is_valid_empty_spawn_block(world.as_ref(), state, &EntityType::PILLAGER) {
            return false;
        }
        let is_thundering = world
            .weather
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .thundering;
        if !check_spawn_rules(
            &EntityType::PILLAGER,
            world.as_ref(),
            &pos,
            is_thundering,
            EntitySpawnReason::Patrol,
        ) {
            return false;
        }

        let spawn_pos = Vector3::new(
            f64::from(pos.0.x) + 0.5,
            f64::from(pos.0.y),
            f64::from(pos.0.z) + 0.5,
        );
        let pillager = from_type(&EntityType::PILLAGER, spawn_pos, world, Uuid::new_v4());
        if is_leader
            && let Some(mob) = pillager.get_mob()
            && let Some(patrol) = mob.as_patrolling_monster()
        {
            patrol.set_patrol_leader(true);
            patrol.find_patrol_target();
        }
        finalize_spawn(&pillager, world, EntitySpawnReason::Patrol, None);
        world.spawn_entity(pillager)
    }
}
