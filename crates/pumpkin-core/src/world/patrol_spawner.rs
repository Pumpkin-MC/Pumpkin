use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering::Relaxed};

use pumpkin_data::entity::EntityType;
use pumpkin_data::environment_attribute::EnvironmentAttribute;
use pumpkin_data::fluid::Fluid;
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
const VILLAGE_EXCLUSION_SECTIONS: i32 = 2;
const SPAWN_OFFSET_MIN: i32 = 24;
const SPAWN_OFFSET_RANGE: i32 = 24;
const CHUNK_CHECK_RADIUS: i32 = 10;

/// Vanilla `net.minecraft.world.level.levelgen.PatrolSpawner`.
#[derive(Default)]
pub struct PatrolSpawner {
    next_tick: AtomicI32,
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

        let day = world
            .level_time
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .query_day();
        if day < 5 || !world.is_bright_outside() {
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

        let initial_pos = BlockPos::new(x, player_pos.0.y, z);
        if !world.environment_attributes().get_value_bool(
            EnvironmentAttribute::GameplayCanPillagerPatrolSpawn,
            &initial_pos,
        ) {
            return;
        }

        let difficulty = RegionalDifficulty::at(world, initial_pos.to_f64());
        let group_size = difficulty.effective_difficulty.ceil() as i32 + 1;

        let mut leader_target = None;
        for i in 0..group_size {
            let y =
                world.get_heightmap_height(ChunkHeightmapType::MotionBlockingNoLeaves, x, z) + 1;
            let spawn_block = BlockPos::new(x, y, z);
            if i == 0 {
                if !Self::spawn_patrol_member(world, spawn_block, true, &mut leader_target) {
                    break;
                }
            } else {
                Self::spawn_patrol_member(world, spawn_block, false, &mut leader_target);
            }
            x += rng.random_range(0..5) - rng.random_range(0..5);
            z += rng.random_range(0..5) - rng.random_range(0..5);
        }
    }

    fn spawn_patrol_member(
        world: &Arc<World>,
        pos: BlockPos,
        is_leader: bool,
        leader_target: &mut Option<BlockPos>,
    ) -> bool {
        if !world.has_chunks_at(pos.0.x, pos.0.z, pos.0.x, pos.0.z) {
            return false;
        }
        let state = world.get_block_state(&pos);
        if !is_valid_empty_spawn_block(
            world.as_ref(),
            state,
            Fluid::of_block_state(state.id),
            &EntityType::PILLAGER,
        ) {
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
        if let Some(mob) = pillager.get_mob()
            && let Some(patrol) = mob.as_patrolling_monster()
        {
            if is_leader {
                patrol.set_patrol_leader(true);
                patrol.find_patrol_target();
                *leader_target = patrol.get_patrol_target();
            } else if let Some(target) = *leader_target {
                patrol.set_patrol_target(target);
            }
        }
        finalize_spawn(&pillager, world, EntitySpawnReason::Patrol, None);
        world.spawn_entity(pillager)
    }
}
