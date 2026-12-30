use std::sync::{Arc, Mutex};

use pumpkin_data::entity::EntityType;
use pumpkin_data::environment_attribute::DayTimeline;
use pumpkin_data::tag::{self, Taggable};
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_world::chunk::ChunkHeightmapType;
use rand::RngExt;
use uuid::Uuid;

use crate::entity::EntityBase;
use crate::entity::mob::MobEntity;
use crate::entity::mob::spawn::{EntitySpawnReason, finalize_spawn};
use crate::entity::r#type::from_type;
use crate::world::World;

const SIEGE_CHANCE: i32 = 10;
const SIEGE_SIZE: i32 = 20;
const SPAWN_INTERVAL: i32 = 2;
const SPAWN_DISTANCE: f32 = 32.0;
const SETUP_ATTEMPTS: i32 = 10;
const SPAWN_POS_ATTEMPTS: i32 = 10;
const SPAWN_POS_SPREAD: i32 = 16;

#[derive(Default, PartialEq, Eq)]
enum SiegeState {
    SiegeTonight,
    #[default]
    SiegeDone,
}

struct Siege {
    is_set_up: bool,
    state: SiegeState,
    zombies_to_spawn: i32,
    next_spawn_time: i32,
    spawn_pos: BlockPos,
}

impl Default for Siege {
    fn default() -> Self {
        Self {
            is_set_up: false,
            state: SiegeState::default(),
            zombies_to_spawn: 0,
            next_spawn_time: 0,
            spawn_pos: BlockPos::new(0, 0, 0),
        }
    }
}

/// Sends a wave of zombies at a village one night in ten.
#[derive(Default)]
pub struct VillageSiege {
    siege: Mutex<Siege>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::world) enum SiegeTick {
    Roll,
    Wave,
    Reset,
}

impl VillageSiege {
    fn is_roll_time(world: &World) -> bool {
        !world.dimension.has_fixed_time
            && world
                .get_time_of_day()
                .rem_euclid(i64::from(DayTimeline::PERIOD_TICKS))
                == i64::from(DayTimeline::ROLL_VILLAGE_SIEGE_TIME_MARKER)
    }

    // A pending roll can start a siege. Let replay decide whether a wave is active.
    pub(in crate::world) fn deferred_tick(world: &World, spawn_enemies: bool) -> SiegeTick {
        if !spawn_enemies || world.is_bright_outside() {
            SiegeTick::Reset
        } else if Self::is_roll_time(world) {
            SiegeTick::Roll
        } else {
            SiegeTick::Wave
        }
    }

    /// Reset a finished siege at daylight even when no zombies are due.
    /// Only a new roll or an active wave needs access to village chunks.
    pub(in crate::world) fn prepare_tick(
        &self,
        world: &World,
        spawn_enemies: bool,
    ) -> Option<SiegeTick> {
        let mut siege = self
            .siege
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let tick = if Self::is_roll_time(world) {
            Some(SiegeTick::Roll)
        } else {
            (siege.state == SiegeState::SiegeTonight).then_some(SiegeTick::Wave)
        };
        if (tick.is_some() || siege.is_set_up) && (!spawn_enemies || world.is_bright_outside()) {
            siege.state = SiegeState::SiegeDone;
            siege.is_set_up = false;
            return None;
        }
        tick
    }

    pub fn tick(&self, world: &Arc<World>, spawn_enemies: bool) {
        if let Some(tick) = self.prepare_tick(world, spawn_enemies) {
            self.run_tick(world, spawn_enemies, tick);
        }
    }

    pub(in crate::world) fn run_tick(
        &self,
        world: &Arc<World>,
        spawn_enemies: bool,
        tick: SiegeTick,
    ) {
        let spawn_pos = {
            let mut siege = self
                .siege
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if tick == SiegeTick::Reset || world.is_bright_outside() || !spawn_enemies {
                siege.state = SiegeState::SiegeDone;
                siege.is_set_up = false;
                return;
            }
            // A delayed tick may resume after the clock has passed the roll marker.
            if tick == SiegeTick::Roll {
                siege.state = if rand::random_range(0..SIEGE_CHANCE) == 0 {
                    SiegeState::SiegeTonight
                } else {
                    SiegeState::SiegeDone
                };
            }
            if siege.state == SiegeState::SiegeDone {
                return;
            }
            if !siege.is_set_up {
                if !try_to_setup_siege(world, &mut siege) {
                    return;
                }
                siege.is_set_up = true;
            }
            if siege.next_spawn_time > 0 {
                siege.next_spawn_time -= 1;
                return;
            }
            siege.next_spawn_time = SPAWN_INTERVAL;
            if siege.zombies_to_spawn > 0 {
                siege.zombies_to_spawn -= 1;
                Some(siege.spawn_pos)
            } else {
                siege.state = SiegeState::SiegeDone;
                None
            }
        };
        if let Some(spawn_pos) = spawn_pos {
            try_spawn(world, spawn_pos);
        }
    }
}

fn try_to_setup_siege(world: &Arc<World>, siege: &mut Siege) -> bool {
    let mut rng = rand::rng();
    for player in world.players.load().iter() {
        if player.is_spectator() {
            continue;
        }
        let center = player.get_entity().block_pos.load();
        if !world.is_village(&center)
            || world
                .get_biome(&center)
                .has_tag(&tag::WorldgenBiome::MINECRAFT_WITHOUT_ZOMBIE_SIEGES)
        {
            continue;
        }
        for _ in 0..SETUP_ATTEMPTS {
            let angle = rng.random::<f32>() * std::f32::consts::TAU;
            siege.spawn_pos = BlockPos::new(
                center.0.x + (angle.cos() * SPAWN_DISTANCE).floor() as i32,
                center.0.y,
                center.0.z + (angle.sin() * SPAWN_DISTANCE).floor() as i32,
            );
            if find_random_spawn_pos(world, siege.spawn_pos).is_some() {
                siege.next_spawn_time = 0;
                siege.zombies_to_spawn = SIEGE_SIZE;
                break;
            }
        }
        return true;
    }
    false
}

fn try_spawn(world: &Arc<World>, spawn_pos: BlockPos) {
    let Some(pos) = find_random_spawn_pos(world, spawn_pos) else {
        return;
    };
    let zombie = from_type(
        &EntityType::ZOMBIE,
        Vector3::default(),
        world,
        Uuid::new_v4(),
    );
    finalize_spawn(&zombie, world, EntitySpawnReason::Event, None);
    let entity = zombie.get_entity();
    entity.set_pos(pos);
    entity.set_rotation(rand::random::<f32>() * 360.0, 0.0);
    world.spawn_entity(zombie);
}

fn find_random_spawn_pos(world: &Arc<World>, pos: BlockPos) -> Option<Vector3<f64>> {
    let mut rng = rand::rng();
    for _ in 0..SPAWN_POS_ATTEMPTS {
        let x = pos.0.x + rng.random_range(0..SPAWN_POS_SPREAD) - SPAWN_POS_SPREAD / 2;
        let z = pos.0.z + rng.random_range(0..SPAWN_POS_SPREAD) - SPAWN_POS_SPREAD / 2;
        let y = world.get_heightmap_height(ChunkHeightmapType::WorldSurface, x, z) + 1;
        let offset = BlockPos::new(x, y, z);
        if world.is_village(&offset)
            && MobEntity::check_monster_spawn_rules(
                &EntityType::ZOMBIE,
                world.as_ref(),
                &offset,
                world.is_thundering(),
                EntitySpawnReason::Event,
            )
        {
            return Some(Vector3::new(
                f64::from(x) + 0.5,
                f64::from(y),
                f64::from(z) + 0.5,
            ));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::SiegeState;
    use crate::entity::ai::test_support;
    use crate::world::TickingChunks;
    use pumpkin_data::dimension::Dimension;
    use pumpkin_util::Difficulty;

    fn set_up_wave(world: &crate::world::World, next_spawn_time: i32) {
        let mut wave = world.village_siege.siege.lock().unwrap();
        wave.state = SiegeState::SiegeTonight;
        wave.is_set_up = true;
        wave.next_spawn_time = next_spawn_time;
        wave.zombies_to_spawn = 0;
    }

    #[tokio::test]
    async fn a_deferred_tick_keeps_its_wave_if_an_earlier_roll_starts_a_siege()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        world.set_time_of_day(16500)?;
        let step = super::VillageSiege::deferred_tick(&world, true);
        // The preceding roll succeeds after this tick was queued.
        set_up_wave(&world, 2);
        world.village_siege.run_tick(&world, true, step);
        assert_eq!(world.village_siege.siege.lock().unwrap().next_spawn_time, 1);
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_completed_siege_resets_before_the_next_wave()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let siege = &world.village_siege;
        for (time, spawn_monsters) in [(6000, true), (16500, false)] {
            world.set_time_of_day(16500)?;
            // The last zombie has spawned and the next tick ends the wave.
            set_up_wave(&world, 0);
            siege.tick(&world, true);
            assert!(siege.siege.lock().unwrap().state == SiegeState::SiegeDone);
            world.set_time_of_day(time)?;
            world.level_info.rcu(|info| {
                let mut info = (**info).clone();
                info.difficulty = Difficulty::Normal;
                info.game_rules.spawn_mobs = true;
                info.game_rules.spawn_monsters = spawn_monsters;
                info
            });
            world
                .tick_weather_and_spawning(TickingChunks::default(), 0)
                .await?;
            assert!(!siege.siege.lock().unwrap().is_set_up);
        }
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_late_chunk_advances_inhabited_time_without_ticking_the_siege_twice()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_util::math::vector2::Vector2;
        use pumpkin_world::chunk::ChunkData;
        use std::sync::atomic::Ordering::Relaxed;

        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let pos = Vector2::new(8, 8);
        let chunk = ChunkData::empty_sync(pos.x, pos.y);
        world.level.loaded_chunks.insert(pos, chunk.clone());
        world.level.maintain_regions_for([pos]).await?;
        world.set_time_of_day(16500)?;
        world.level_info.rcu(|info| {
            let mut info = (**info).clone();
            info.difficulty = Difficulty::Normal;
            info.game_rules.spawn_mobs = true;
            info.game_rules.spawn_monsters = true;
            info
        });
        let siege = &world.village_siege;
        set_up_wave(&world, 2);
        world
            .tick_weather_and_spawning(TickingChunks::default(), 0)
            .await?;
        assert_eq!(siege.siege.lock().unwrap().next_spawn_time, 1);
        world
            .tick_late_chunks(std::iter::once(pos).collect(), 0, false, &mut Vec::new())
            .await?;
        assert_eq!(siege.siege.lock().unwrap().next_spawn_time, 1);
        assert_eq!(chunk.inhabited_time.load(Relaxed), 1);
        server.shutdown().await;
        Ok(())
    }
}
