use crate::block::PathComputationType;
use crate::entity::EntityBase;
use crate::entity::mob::spawn::finalize_spawn;
use crate::entity::r#type::{check_spawn_rules, from_type};
use crate::world::World;
use arc_swap::ArcSwap;
use dashmap::DashMap;
use pumpkin_data::biome::Spawner;
use pumpkin_data::chunk::Biome;
use pumpkin_data::dimension::Dimension;
use pumpkin_data::entity::{EntityType, MobCategory, SpawnLocation};
use pumpkin_data::tag::Block::MINECRAFT_PREVENT_MOB_SPAWNING_INSIDE;
use pumpkin_data::tag::Fluid::{MINECRAFT_LAVA, MINECRAFT_WATER};
use pumpkin_data::tag::Taggable;
use pumpkin_data::tag::WorldgenBiome::MINECRAFT_REDUCE_WATER_AMBIENT_SPAWNS;
use pumpkin_data::{Block, BlockDirection, BlockState, SpawnFloorPredicate};
use pumpkin_util::GameMode;
use pumpkin_util::math::get_section_cord;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector2::Vector2;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::random::xoroshiro128::Xoroshiro;
use pumpkin_util::random::{RandomImpl, get_seed};
use pumpkin_world::chunk::{ChunkData, ChunkHeightmapType};
use pumpkin_world::generation::proto_chunk::GenerationCache;
use rand::seq::IndexedRandom;
use rand::{RngExt, rng};
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering::Relaxed};
use uuid::Uuid;

const MAGIC_NUMBER: i32 = 17 * 17;

pub(crate) const SPAWN_DISTANCE_CHUNK: u8 = 8;

pub struct MobCounts([AtomicI32; 8]);

impl Default for MobCounts {
    fn default() -> Self {
        Self(std::array::from_fn(|_| AtomicI32::new(0)))
    }
}

impl fmt::Debug for MobCounts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list()
            .entries(self.0.iter().map(|a| a.load(Relaxed)))
            .finish()
    }
}

impl Clone for MobCounts {
    fn clone(&self) -> Self {
        Self(std::array::from_fn(|i| {
            AtomicI32::new(self.0[i].load(Relaxed))
        }))
    }
}

impl MobCounts {
    #[inline]
    pub fn add(&self, category: &'static MobCategory) {
        self.0[category.id].fetch_add(1, Relaxed);
    }

    #[inline]
    pub fn remove(&self, category: &'static MobCategory) {
        self.0[category.id].fetch_sub(1, Relaxed);
    }

    #[inline]
    pub fn can_spawn(&self, category: &'static MobCategory) -> bool {
        self.0[category.id].load(Relaxed) < category.max
    }
}

#[derive(Clone, Copy)]
struct ActiveSpawnPlayer {
    entity_id: i32,
    chunk_pos: Vector2<i32>,
    pos: Vector3<f64>,
}

pub struct LocalMobCapCalculator {
    player_mob_counts: DashMap<i32, MobCounts>,
    players_near_chunk: DashMap<Vector2<i32>, Arc<[i32]>>,
    active_players: Option<Arc<[ActiveSpawnPlayer]>>,
}

impl Clone for LocalMobCapCalculator {
    fn clone(&self) -> Self {
        let player_mob_counts = DashMap::new();
        for r in &self.player_mob_counts {
            player_mob_counts.insert(*r.key(), r.value().clone());
        }
        let players_near_chunk = DashMap::new();
        for r in &self.players_near_chunk {
            players_near_chunk.insert(*r.key(), r.value().clone());
        }
        Self {
            player_mob_counts,
            players_near_chunk,
            active_players: self.active_players.clone(),
        }
    }
}

impl Default for LocalMobCapCalculator {
    fn default() -> Self {
        Self {
            player_mob_counts: DashMap::new(),
            players_near_chunk: DashMap::new(),
            active_players: None,
        }
    }
}

impl fmt::Debug for LocalMobCapCalculator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LocalMobCapCalculator")
            .field("world", &"<skipped>")
            .finish()
    }
}

impl LocalMobCapCalculator {
    fn for_world(world: &World) -> Self {
        let players = world.players.load();
        let mut active = Vec::with_capacity(players.len());
        for player in players.iter() {
            if player.gamemode.load() == GameMode::Spectator {
                continue;
            }
            let entity = player.get_entity();
            active.push(ActiveSpawnPlayer {
                entity_id: player.entity_id(),
                chunk_pos: entity.chunk_pos.load(),
                pos: entity.pos.load(),
            });
        }
        Self {
            player_mob_counts: DashMap::new(),
            players_near_chunk: DashMap::new(),
            active_players: Some(active.into()),
        }
    }

    const fn calc_distance(chunk_pos: Vector2<i32>, player_pos: &Vector3<f64>) -> f64 {
        let dx = ((chunk_pos.x << 4) + 8) as f64 - player_pos.x;
        let dy = ((chunk_pos.y << 4) + 8) as f64 - player_pos.z;
        dx * dx + dy * dy
    }

    fn nearest_player_distance_sq(&self, world: &World, x: f64, y: f64, z: f64) -> Option<f64> {
        let mut min_dst_sq = f64::MAX;
        let mut found = false;
        if let Some(active_players) = &self.active_players {
            for p in active_players.iter() {
                let dx = x - p.pos.x;
                let dy = y - p.pos.y;
                let dz = z - p.pos.z;
                let dist_sq = dx * dx + dy * dy + dz * dz;
                if dist_sq < min_dst_sq {
                    min_dst_sq = dist_sq;
                    found = true;
                }
            }
        } else {
            let players = world.players.load();
            for player in players.iter() {
                if player.gamemode.load() != GameMode::Spectator {
                    let ppos = player.position();
                    let dx = x - ppos.x;
                    let dy = y - ppos.y;
                    let dz = z - ppos.z;
                    let dist_sq = dx * dx + dy * dy + dz * dz;
                    if dist_sq < min_dst_sq {
                        min_dst_sq = dist_sq;
                        found = true;
                    }
                }
            }
        }
        found.then_some(min_dst_sq)
    }

    fn get_players_near(&self, world: &World, chunk_pos: Vector2<i32>) -> Arc<[i32]> {
        if let Some(players) = self.players_near_chunk.get(&chunk_pos) {
            return players.value().clone();
        }

        let mut players = Vec::new();
        if let Some(active_players) = &self.active_players {
            for p in active_players.iter() {
                if (chunk_pos.x - p.chunk_pos.x).abs() <= 9
                    && (chunk_pos.y - p.chunk_pos.y).abs() <= 9
                    && Self::calc_distance(chunk_pos, &p.pos) < 16384.0
                {
                    players.push(p.entity_id);
                }
            }
        } else {
            for player in world.players.load().iter() {
                if player.gamemode.load() == GameMode::Spectator {
                    continue;
                }
                if Self::calc_distance(chunk_pos, &player.position()) < 16384.0 {
                    players.push(player.entity_id());
                }
            }
        }
        let players: Arc<[i32]> = players.into();
        self.players_near_chunk.insert(chunk_pos, players.clone());
        players
    }

    pub fn add_mob(&self, chunk_pos: Vector2<i32>, world: &World, category: &'static MobCategory) {
        let players = self.get_players_near(world, chunk_pos);
        for &player in players.iter() {
            self.player_mob_counts
                .entry(player)
                .or_default()
                .add(category);
        }
    }

    pub fn remove_mob(
        &self,
        chunk_pos: Vector2<i32>,
        world: &World,
        category: &'static MobCategory,
    ) {
        let players = self.get_players_near(world, chunk_pos);
        for &player in players.iter() {
            if let Some(count) = self.player_mob_counts.get(&player) {
                count.remove(category);
            }
        }
    }

    pub fn can_spawn(
        &self,
        category: &'static MobCategory,
        world: &World,
        chunk_pos: Vector2<i32>,
    ) -> bool {
        let players = self.get_players_near(world, chunk_pos);
        for &player in players.iter() {
            if let Some(count) = self.player_mob_counts.get(&player) {
                if count.can_spawn(category) {
                    return true;
                }
            } else {
                return true;
            }
        }
        false
    }
}

#[derive(Debug, Clone)]
struct PointCharge(BlockPos, f64);

impl PointCharge {
    /// Change in spawn potential this charge adds at `pos`.
    ///
    /// Widen before subtracting, like vanilla's `Vec3i.distSqr` does with `i2d`;
    /// multiplying in `i32` overflows past ~46341 blocks before any cast runs.
    fn get_potential_change(&self, pos: &BlockPos) -> f64 {
        let dx = self.0.0.x as f64 - pos.0.x as f64;
        let dy = self.0.0.y as f64 - pos.0.y as f64;
        let dz = self.0.0.z as f64 - pos.0.z as f64;
        let dist_sq = dx * dx + dy * dy + dz * dz;
        if dist_sq == 0.0 {
            f64::INFINITY
        } else {
            self.1 / dist_sq.sqrt()
        }
    }
}

#[derive(Default, Debug)]
struct PotentialCalculator(std::sync::Mutex<Vec<PointCharge>>);

impl Clone for PotentialCalculator {
    fn clone(&self) -> Self {
        Self(std::sync::Mutex::new(
            self.0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone(),
        ))
    }
}

impl PotentialCalculator {
    pub fn add_charge(&self, pos: &BlockPos, charge: f64) {
        if charge != 0.0 {
            self.0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(PointCharge(*pos, charge));
        }
    }

    pub fn remove_charge(&self, pos: &BlockPos, charge: f64) {
        if charge != 0.0 {
            let mut charges = self
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(idx) = charges.iter().position(|c| c.0 == *pos && c.1 == charge) {
                charges.swap_remove(idx);
            }
        }
    }

    pub fn get_potential_energy_change(&self, pos: &BlockPos, charge: f64) -> f64 {
        if charge == 0.0 {
            return 0.0;
        }
        let mut sum: f64 = 0.0;
        let charges = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for i in charges.iter() {
            sum += i.get_potential_change(pos);
        }
        sum * charge
    }
}

#[derive(Clone, Copy)]
struct SpawnContribution {
    category: &'static MobCategory,
    charge: Option<(BlockPos, f64)>,
    local_chunk: Option<Vector2<i32>>,
}

pub struct SpawnState {
    contributions: std::sync::Mutex<rustc_hash::FxHashMap<i32, SpawnContribution>>,
    spawnable_chunk_count: i32,
    pub mob_category_counts: MobCounts,
    spawn_potential: PotentialCalculator,
    local_mob_cap_calculator: LocalMobCapCalculator,
}

impl Clone for SpawnState {
    fn clone(&self) -> Self {
        let contributions = self
            .contributions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Self {
            contributions: std::sync::Mutex::new(contributions.clone()),
            spawnable_chunk_count: self.spawnable_chunk_count,
            mob_category_counts: self.mob_category_counts.clone(),
            spawn_potential: self.spawn_potential.clone(),
            local_mob_cap_calculator: self.local_mob_cap_calculator.clone(),
        }
    }
}

impl fmt::Debug for SpawnState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SpawnState")
            .field("spawnable_chunk_count", &self.spawnable_chunk_count)
            .field("mob_category_counts", &self.mob_category_counts)
            .field("spawn_potential", &self.spawn_potential)
            .field("local_mob_cap_calculator", &self.local_mob_cap_calculator)
            .finish_non_exhaustive()
    }
}

impl SpawnState {
    #[must_use]
    pub fn empty() -> Self {
        Self {
            contributions: std::sync::Mutex::default(),
            spawnable_chunk_count: 0,
            mob_category_counts: MobCounts::default(),
            spawn_potential: PotentialCalculator::default(),
            local_mob_cap_calculator: LocalMobCapCalculator::default(),
        }
    }

    pub const fn set_spawnable_chunk_count(&mut self, count: i32) {
        self.spawnable_chunk_count = count;
    }

    pub fn add_entity(&self, world: &World, entity: &dyn EntityBase) {
        if let Some(mob) = entity.get_mob()
            && (mob.get_mob_entity().persistence_required.load(Relaxed)
                || mob.requires_custom_persistence())
        {
            return;
        }
        let base_entity = entity.get_entity();
        let entity_type = base_entity.entity_type;
        if entity_type.category == &MobCategory::MISC {
            return;
        }
        let biome = base_entity.current_biome.load();
        let contribution = SpawnContribution {
            category: entity_type.category,
            charge: biome
                .spawn_costs
                .get(entity_type.resource_name)
                .map(|cost| (base_entity.block_pos.load(), cost.charge)),
            local_chunk: (entity.get_mob().is_some() || entity_type.mob)
                .then(|| base_entity.chunk_pos.load()),
        };
        let mut contributions = self
            .contributions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let std::collections::hash_map::Entry::Vacant(entry) =
            contributions.entry(base_entity.entity_id)
        {
            entry.insert(contribution);
            if let Some((position, charge)) = contribution.charge {
                self.spawn_potential.add_charge(&position, charge);
            }
            if let Some(chunk) = contribution.local_chunk {
                self.local_mob_cap_calculator
                    .add_mob(chunk, world, contribution.category);
            }
            self.mob_category_counts.add(contribution.category);
        }
    }

    pub fn remove_entity(&self, world: &World, entity: &dyn EntityBase) {
        let mut contributions = self
            .contributions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(contribution) = contributions.remove(&entity.get_entity().entity_id) {
            if let Some((position, charge)) = contribution.charge {
                self.spawn_potential.remove_charge(&position, charge);
            }
            if let Some(chunk) = contribution.local_chunk {
                self.local_mob_cap_calculator
                    .remove_mob(chunk, world, contribution.category);
            }
            self.mob_category_counts.remove(contribution.category);
        }
    }

    pub fn new(
        chunk_count: i32,
        entities: &ArcSwap<Vec<Arc<dyn EntityBase>>>,
        world: &World,
    ) -> Self {
        let state = Self {
            spawnable_chunk_count: chunk_count,
            local_mob_cap_calculator: LocalMobCapCalculator::for_world(world),
            ..Self::empty()
        };
        for entity in entities.load().iter() {
            if !entity.get_entity().is_removed() {
                state.add_entity(world, entity.as_ref());
            }
        }
        state
    }

    #[inline]
    pub fn can_spawn_for_category_global(&self, category: &'static MobCategory) -> bool {
        self.mob_category_counts.0[category.id].load(Relaxed)
            < category.max * self.spawnable_chunk_count / MAGIC_NUMBER
    }

    pub fn can_spawn_for_category_local(
        &self,
        world: &Arc<World>,
        category: &'static MobCategory,
        chunk_pos: Vector2<i32>,
    ) -> bool {
        self.local_mob_cap_calculator
            .can_spawn(category, world, chunk_pos)
    }

    pub fn can_spawn(
        &self,
        entity_type: &'static EntityType,
        pos: &BlockPos,
        world: &Arc<World>,
    ) -> bool {
        let biome = world.level.get_rough_biome(pos);
        biome
            .spawn_costs
            .get(entity_type.resource_name)
            .is_none_or(|cost| {
                self.spawn_potential
                    .get_potential_energy_change(pos, cost.charge)
                    <= cost.energy_budget
            })
    }
}

#[must_use]
pub fn get_filtered_spawning_categories(
    state: &SpawnState,
    spawn_friendlies: bool,
    spawn_enemies: bool,
    spawn_passives: bool,
) -> Vec<&'static MobCategory> {
    let mut ret = Vec::with_capacity(MobCategory::SPAWNING_CATEGORIES.len());
    for category in MobCategory::SPAWNING_CATEGORIES {
        let is_type_allowed = if category.is_friendly {
            spawn_friendlies
        } else {
            spawn_enemies
        };

        if !is_type_allowed {
            continue;
        }

        if category.is_persistent && !spawn_passives {
            continue;
        }

        if state.can_spawn_for_category_global(category) {
            ret.push(category);
        }
    }
    ret
}

pub fn spawn_for_chunk(
    world: &Arc<World>,
    chunk_pos: Vector2<i32>,
    chunk: &Arc<ChunkData>,
    spawn_state: &SpawnState,
    spawn_list: &Vec<&'static MobCategory>,
    is_thundering: bool,
) {
    for category in spawn_list {
        if spawn_state.can_spawn_for_category_local(world, category, chunk_pos) {
            let random_pos = get_random_pos_within(world.min_y, &chunk_pos, chunk);
            if random_pos.0.y > world.min_y {
                spawn_category_for_position(
                    category,
                    world,
                    random_pos,
                    &chunk_pos,
                    spawn_state,
                    is_thundering,
                );
            }
        }
    }
}

pub fn get_random_pos_within(
    min_y: i32,
    chunk_pos: &Vector2<i32>,
    chunk: &Arc<ChunkData>,
) -> BlockPos {
    let mut rng = Xoroshiro::from_seed(get_seed());

    let x = (chunk_pos.x << 4) + rng.next_bounded_i32(16);
    let z = (chunk_pos.y << 4) + rng.next_bounded_i32(16);
    let temp_y = chunk
        .heightmap
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(ChunkHeightmapType::WorldSurface, x, z, chunk.section.min_y)
        + 1;
    let y = rng.next_inbetween_i32(min_y, temp_y);
    BlockPos::new(x, y, z)
}

/// Spawns the initial passive creatures for a newly generated chunk, like vanilla
/// `NaturalSpawner::spawnMobsForChunkGeneration`.
pub fn spawn_mobs_for_chunk_generation(
    world: &Arc<World>,
    cache: &mut dyn GenerationCache,
    biome: &'static Biome,
    chunk_x: i32,
    chunk_z: i32,
) {
    let mob_settings = &biome.spawners;
    let creatures = &mob_settings.creature;

    if !creatures.iter().any(|s| s.weight > 0) || !world.level_info.load().game_rules.spawn_mobs {
        return;
    }

    let xo = chunk_x << 4;
    let zo = chunk_z << 4;

    while rand::random::<f32>() < biome.creature_spawn_probability {
        let Some(spawner_data) = choose_spawner(creatures, &mut rand::rng()) else {
            continue;
        };

        let count = spawner_data.min_count
            + rand::random_range(0..=(spawner_data.max_count - spawner_data.min_count).max(0));
        let name = spawner_data
            .r#type
            .strip_prefix("minecraft:")
            .unwrap_or(spawner_data.r#type);
        let Some(entity_type) = EntityType::from_name(name) else {
            return;
        };

        let mut x = xo + rand::random_range(0..16);
        let mut z = zo + rand::random_range(0..16);
        let start_x = x;
        let start_z = z;

        let mut group_data = None;
        for _ in 0..count {
            let mut success = false;

            for _ in 0..4 {
                if success {
                    break;
                }

                let pos = get_top_non_colliding_pos(world, cache, entity_type, x, z);

                if entity_type.summonable && is_spawn_position_ok_cache(cache, &pos, entity_type) {
                    let width = f64::from(entity_type.dimension[0]);
                    let fx =
                        (f64::from(x)).clamp(f64::from(xo) + width, f64::from(xo) + 16.0 - width);
                    let fz =
                        (f64::from(z)).clamp(f64::from(zo) + width, f64::from(zo) + 16.0 - width);
                    let spawn_pos_f64 = Vector3::new(fx, f64::from(pos.0.y), fz);
                    let check_pos = BlockPos::new(fx.floor() as i32, pos.0.y, fz.floor() as i32);

                    if world.is_space_empty(entity_type.get_spawn_bounding_box(
                        fx,
                        f64::from(pos.0.y),
                        fz,
                    )) && check_spawn_rules(
                        entity_type,
                        world,
                        &check_pos,
                        false,
                        crate::entity::mob::spawn::EntitySpawnReason::ChunkGeneration,
                    ) {
                        let entity = from_type(entity_type, spawn_pos_f64, world, Uuid::new_v4());
                        entity
                            .get_entity()
                            .set_rotation(rand::random::<f32>() * 360.0, 0.0);
                        if entity
                            .get_mob()
                            .is_none_or(|mob| mob.check_spawn_obstruction(world))
                        {
                            group_data = finalize_spawn(
                                &entity,
                                world,
                                crate::entity::mob::spawn::EntitySpawnReason::ChunkGeneration,
                                group_data,
                            );
                            world.spawn_entity_non_save(entity);
                            success = true;
                        }
                    }
                }

                x += rand::random_range(0..5) - rand::random_range(0..5);
                z += rand::random_range(0..5) - rand::random_range(0..5);
                while x < xo || x >= xo + 16 || z < zo || z >= zo + 16 {
                    x = start_x + rand::random_range(0..5) - rand::random_range(0..5);
                    z = start_z + rand::random_range(0..5) - rand::random_range(0..5);
                }
            }
        }
    }
}

pub fn get_top_non_colliding_pos(
    world: &World,
    cache: &dyn GenerationCache,
    entity_type: &'static EntityType,
    x: i32,
    z: i32,
) -> BlockPos {
    let mut y = cache.get_top_y(&entity_type.spawn_restriction.heightmap, x, z);
    let mut pos_vec = Vector3::new(x, y, z);
    let min_y = world.min_y;

    if world.dimension.has_ceiling {
        loop {
            y -= 1;
            pos_vec.y = y;
            if GenerationCache::get_block_state(cache, &pos_vec)
                .to_state()
                .is_air()
                || y <= min_y
            {
                break;
            }
        }

        loop {
            y -= 1;
            pos_vec.y = y;
            if !GenerationCache::get_block_state(cache, &pos_vec)
                .to_state()
                .is_air()
                || y <= min_y
            {
                break;
            }
        }
    }

    let pos = BlockPos::new(x, y, z);

    adjust_spawn_position_cache(cache, pos, entity_type)
}

pub fn adjust_spawn_position_cache(
    cache: &dyn GenerationCache,
    pos: BlockPos,
    entity_type: &'static EntityType,
) -> BlockPos {
    if matches!(
        entity_type.spawn_restriction.location,
        SpawnLocation::OnGround
    ) {
        let below = pos.down();
        let state = GenerationCache::get_block_state(cache, &below.0).to_state();

        if !state.is_full_cube() && !state.is_liquid() {
            return below;
        }
    }
    pos
}

pub fn adjust_spawn_position(
    world: &World,
    pos: BlockPos,
    entity_type: &'static EntityType,
) -> BlockPos {
    if matches!(
        entity_type.spawn_restriction.location,
        SpawnLocation::OnGround
    ) {
        let below = pos.down();
        let (block, state) = world.get_block_and_state(&below);
        if world
            .block_registry
            .is_pathfindable(block, state, PathComputationType::Land)
        {
            return below;
        }
    }
    pos
}

#[allow(clippy::too_many_lines)]
pub fn spawn_category_for_position(
    category: &'static MobCategory,
    world: &Arc<World>,
    pos: BlockPos,
    chunk_pos: &Vector2<i32>,
    spawn_state: &SpawnState,
    is_thundering: bool,
) {
    let y_start = pos.0.y;
    let state = world.get_block_state(&pos);
    if state.is_solid_block() || state.is_full_cube() {
        return;
    }

    let mut cluster_size = 0;

    for _ in 0..3 {
        let mut x = pos.0.x;
        let mut z = pos.0.z;
        let mut current_spawner: Option<&'static Spawner> = None;
        let mut max = (rng().random::<f32>() * 4.0).ceil() as i32;
        let mut group_size = 0;
        let mut group_data = None;
        let mut ll = 0;

        while ll < max {
            x += rng().random_range(0..6) - rng().random_range(0..6);
            z += rng().random_range(0..6) - rng().random_range(0..6);
            let check_pos = BlockPos::new(x, y_start, z);
            let xx = f64::from(x) + 0.5;
            let zz = f64::from(z) + 0.5;

            let nearest_player_distance_sq = spawn_state
                .local_mob_cap_calculator
                .nearest_player_distance_sq(world, xx, f64::from(y_start), zz);

            if let Some(player_distance_sq) = nearest_player_distance_sq
                && is_right_distance_to_player_and_spawn_point(
                    world,
                    &check_pos,
                    chunk_pos,
                    player_distance_sq,
                )
            {
                if current_spawner.is_none() {
                    let Some(spawner) = get_random_spawn_mob_at(world, category, &check_pos) else {
                        break;
                    };
                    current_spawner = Some(spawner);
                    max = spawner.min_count
                        + rng().random_range(0..=(spawner.max_count - spawner.min_count).max(0));
                }

                let Some(spawner) = current_spawner else {
                    break;
                };
                let name = spawner
                    .r#type
                    .strip_prefix("minecraft:")
                    .unwrap_or(spawner.r#type);
                let Some(entity_type) = EntityType::from_name(name) else {
                    break;
                };

                if is_valid_spawn_position_for_type(
                    world,
                    &check_pos,
                    category,
                    entity_type,
                    spawner.r#type,
                    player_distance_sq,
                    is_thundering,
                ) && spawn_state.can_spawn(entity_type, &check_pos, world)
                {
                    let spawn_pos_f64 = Vector3::new(xx, f64::from(y_start), zz);
                    let entity = from_type(entity_type, spawn_pos_f64, world, Uuid::new_v4());
                    entity
                        .get_entity()
                        .set_rotation(rng().random::<f32>() * 360.0, 0.0);

                    let is_valid_for_mob = entity.get_mob().is_none_or(|mob| {
                        let despawn_dist = f64::from(entity_type.category.despawn_distance);
                        !(player_distance_sq > despawn_dist * despawn_dist
                            && mob.remove_when_far_away(player_distance_sq))
                            && mob.check_spawn_obstruction(world)
                    });

                    if is_valid_for_mob {
                        group_data = finalize_spawn(
                            &entity,
                            world,
                            crate::entity::mob::spawn::EntitySpawnReason::Natural,
                            group_data,
                        );
                        cluster_size += 1;
                        group_size += 1;
                        let max_group_size_reached = entity
                            .get_mob()
                            .is_some_and(|mob| mob.is_max_group_size_reached(group_size));
                        world.spawn_entity_non_save(entity);
                        if cluster_size >= entity_type.limit_per_chunk {
                            return;
                        }

                        if max_group_size_reached {
                            break;
                        }
                    }
                }
            }

            ll += 1;
        }
    }
}

#[must_use]
pub fn get_nearest_player(pos: &Vector3<f64>, player_positions: &[Vector3<f64>]) -> f64 {
    let mut min_dst_sq = f64::MAX;

    for player_pos in player_positions {
        let cur_dst_sq = player_pos.squared_distance_to_vec(pos);
        if cur_dst_sq < min_dst_sq {
            min_dst_sq = cur_dst_sq;
        }
    }
    min_dst_sq
}

#[must_use]
pub fn is_right_distance_to_player_and_spawn_point(
    world: &World,
    pos: &BlockPos,
    chunk_pos: &Vector2<i32>,
    nearest_player_distance_sq: f64,
) -> bool {
    if nearest_player_distance_sq <= 576.0 {
        return false;
    }

    if world.dimension == Dimension::OVERWORLD {
        let level_info = world.level_info.load();
        let dx = f64::from(level_info.spawn_x - pos.0.x);
        let dy = (f64::from(level_info.spawn_y) + 0.5) - f64::from(pos.0.y);
        let dz = f64::from(level_info.spawn_z - pos.0.z);
        if dx * dx + dy * dy + dz * dz < 576.0 {
            return false;
        }
    }

    let chunk_x = get_section_cord(pos.0.x);
    let chunk_z = get_section_cord(pos.0.z);
    let target_chunk = Vector2::new(chunk_x, chunk_z);
    target_chunk == *chunk_pos
        || (world
            .active_chunks
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(&target_chunk)
            && world
                .worldborder
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .contains_block(pos.0.x, pos.0.z))
}

#[must_use]
pub fn can_spawn_mob_at(
    world: &World,
    category: &'static MobCategory,
    spawner_type: &'static str,
    pos: &BlockPos,
) -> bool {
    let biome = world.level.get_rough_biome(pos);
    let spawners = match category.id {
        id if id == MobCategory::MONSTER.id => biome.spawners.monster,
        id if id == MobCategory::CREATURE.id => biome.spawners.creature,
        id if id == MobCategory::AMBIENT.id => biome.spawners.ambient,
        id if id == MobCategory::AXOLOTLS.id => biome.spawners.axolotls,
        id if id == MobCategory::UNDERGROUND_WATER_CREATURE.id => {
            biome.spawners.underground_water_creature
        }
        id if id == MobCategory::WATER_CREATURE.id => biome.spawners.water_creature,
        id if id == MobCategory::WATER_AMBIENT.id => biome.spawners.water_ambient,
        id if id == MobCategory::MISC.id => biome.spawners.misc,
        _ => biome.spawners.misc,
    };
    let target = spawner_type
        .strip_prefix("minecraft:")
        .unwrap_or(spawner_type);
    spawners.iter().any(|s| {
        let name = s.r#type.strip_prefix("minecraft:").unwrap_or(s.r#type);
        name == target
    })
}

/// Picks a weighted random spawner for `category` from the biome at `block_pos`, like
/// vanilla `NaturalSpawner::getRandomSpawnMobAt`.
#[must_use]
pub fn get_random_spawn_mob_at(
    world: &Arc<World>,
    category: &'static MobCategory,
    block_pos: &BlockPos,
) -> Option<&'static Spawner> {
    let biome = world.level.get_rough_biome(block_pos);
    if category == &MobCategory::WATER_AMBIENT
        && biome.has_tag(&MINECRAFT_REDUCE_WATER_AMBIENT_SPAWNS)
        && rng().random::<f32>() < 0.98f32
    {
        None
    } else {
        let spawners = match category.id {
            id if id == MobCategory::MONSTER.id => biome.spawners.monster,
            id if id == MobCategory::CREATURE.id => biome.spawners.creature,
            id if id == MobCategory::AMBIENT.id => biome.spawners.ambient,
            id if id == MobCategory::AXOLOTLS.id => biome.spawners.axolotls,
            id if id == MobCategory::UNDERGROUND_WATER_CREATURE.id => {
                biome.spawners.underground_water_creature
            }
            id if id == MobCategory::WATER_CREATURE.id => biome.spawners.water_creature,
            id if id == MobCategory::WATER_AMBIENT.id => biome.spawners.water_ambient,
            id if id == MobCategory::MISC.id => biome.spawners.misc,
            _ => biome.spawners.misc,
        };
        choose_spawner(spawners, &mut rng())
    }
}

/// Picks a spawner in proportion to its weight, like vanilla `WeightedList::getRandom`.
/// Returns `None` for an empty list or when every weight is zero.
fn choose_spawner<'a, R: rand::Rng + ?Sized>(
    spawners: &'a [Spawner],
    rng: &mut R,
) -> Option<&'a Spawner> {
    spawners.choose_weighted(rng, |s| s.weight).ok()
}

#[must_use]
pub fn is_valid_spawn_position_for_type(
    world: &Arc<World>,
    block_pos: &BlockPos,
    category: &'static MobCategory,
    entity_type: &'static EntityType,
    spawner_type: &'static str,
    distance: f64,
    is_thundering: bool,
) -> bool {
    if category == &MobCategory::MISC || entity_type.category == &MobCategory::MISC {
        return false;
    }
    if !entity_type.can_spawn_far_from_player
        && distance
            > f64::from(entity_type.category.despawn_distance)
                * f64::from(entity_type.category.despawn_distance)
    {
        return false;
    }
    if !entity_type.summonable || !can_spawn_mob_at(world, category, spawner_type, block_pos) {
        return false;
    }
    if !is_spawn_position_ok(world, block_pos, entity_type) {
        return false;
    }
    if !check_spawn_rules(
        entity_type,
        world,
        block_pos,
        is_thundering,
        crate::entity::mob::spawn::EntitySpawnReason::Natural,
    ) {
        return false;
    }
    if !world.is_space_empty(entity_type.get_spawn_bounding_box(
        f64::from(block_pos.0.x) + 0.5,
        f64::from(block_pos.0.y),
        f64::from(block_pos.0.z) + 0.5,
    )) {
        return false;
    }
    true
}

#[must_use]
pub fn is_spawn_position_ok(
    world: &Arc<World>,
    block_pos: &BlockPos,
    entity_type: &'static EntityType,
) -> bool {
    let within_bounds = world
        .worldborder
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .contains_block(block_pos.0.x, block_pos.0.z);

    match entity_type.spawn_restriction.location {
        SpawnLocation::InLava => {
            within_bounds && world.get_fluid(block_pos).has_tag(&MINECRAFT_LAVA)
        }
        SpawnLocation::InWater => {
            if !within_bounds {
                return false;
            }
            let above_state = world.get_block_state(&block_pos.up());
            world.get_fluid(block_pos).has_tag(&MINECRAFT_WATER) && !above_state.is_solid_block()
        }
        SpawnLocation::OnGround => {
            if !within_bounds {
                return false;
            }
            let down = world.get_block_state(&block_pos.down());
            let up = world.get_block_state(&block_pos.up());
            let cur = world.get_block_state(block_pos);
            let is_valid_spawn_below = is_valid_spawn_floor(down, entity_type);

            if is_valid_spawn_below {
                is_valid_empty_spawn_block(cur, entity_type)
                    && is_valid_empty_spawn_block(up, entity_type)
            } else {
                false
            }
        }
        SpawnLocation::Unrestricted => true,
    }
}

#[must_use]
pub fn is_spawn_position_ok_cache(
    cache: &dyn GenerationCache,
    block_pos: &BlockPos,
    entity_type: &'static EntityType,
) -> bool {
    let pos_vec = block_pos.0;
    let state = GenerationCache::get_block_state(cache, &pos_vec).to_state();

    match entity_type.spawn_restriction.location {
        SpawnLocation::InLava => {
            state.is_liquid() && Block::from_state_id(state.id).has_tag(&MINECRAFT_LAVA)
        }
        SpawnLocation::InWater => {
            let above_pos = block_pos.up().0;
            let above_state = GenerationCache::get_block_state(cache, &above_pos).to_state();

            state.is_liquid()
                && Block::from_state_id(state.id).has_tag(&MINECRAFT_WATER)
                && !above_state.is_solid_block()
        }
        SpawnLocation::OnGround => {
            let down_pos = block_pos.down().0;
            let up_pos = block_pos.up().0;

            let down = GenerationCache::get_block_state(cache, &down_pos).to_state();
            let up = GenerationCache::get_block_state(cache, &up_pos).to_state();

            let is_valid_spawn_below = is_valid_spawn_floor(down, entity_type);

            if is_valid_spawn_below {
                is_valid_empty_spawn_block(state, entity_type)
                    && is_valid_empty_spawn_block(up, entity_type)
            } else {
                false
            }
        }
        SpawnLocation::Unrestricted => true,
    }
}

#[must_use]
pub fn is_valid_empty_spawn_block(
    state: &'static BlockState,
    entity_type: &'static EntityType,
) -> bool {
    if state.is_full_cube() {
        return false;
    }
    if state.is_liquid() {
        return false;
    }
    if Block::from_state_id(state.id).has_tag(&MINECRAFT_PREVENT_MOB_SPAWNING_INSIDE) {
        return false;
    }
    !is_block_dangerous(entity_type, state)
}

#[must_use]
pub(crate) fn is_valid_spawn_floor(
    state: &'static BlockState,
    entity_type: &'static EntityType,
) -> bool {
    match Block::from_state_id(state.id).spawn_floor_predicate() {
        SpawnFloorPredicate::Default => {
            state.is_side_solid(BlockDirection::Up) && state.luminance < 14
        }
        SpawnFloorPredicate::Never => false,
        SpawnFloorPredicate::Always => true,
        SpawnFloorPredicate::OcelotOrParrot => {
            entity_type == &EntityType::OCELOT || entity_type == &EntityType::PARROT
        }
        SpawnFloorPredicate::PolarBear => entity_type == &EntityType::POLAR_BEAR,
        SpawnFloorPredicate::FireImmune => entity_type.fire_immune,
    }
}

fn is_block_dangerous(entity_type: &'static EntityType, state: &'static BlockState) -> bool {
    let block = Block::from_state_id(state.id);
    if block.has_tag(entity_type.immune_to) {
        return false;
    }
    if !entity_type.fire_immune && is_burning_block(block) {
        return true;
    }
    block.id == Block::WITHER_ROSE.id
        || block.id == Block::SWEET_BERRY_BUSH.id
        || block.id == Block::CACTUS.id
        || block.id == Block::POWDER_SNOW.id
}

fn is_burning_block(block: &Block) -> bool {
    block.has_tag(&pumpkin_data::tag::Block::MINECRAFT_FIRE)
        || block.id == Block::LAVA.id
        || block.id == Block::MAGMA_BLOCK.id
        || block.id == Block::LAVA_CAULDRON.id
        || block.id == Block::CAMPFIRE.id
        || block.id == Block::SOUL_CAMPFIRE.id
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn spawn_state_counts_entities_outside_active_chunks()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::{ai::test_support::world, r#type::from_type};

        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        // Nothing has been marked active, so the entity's chunk is outside the
        // simulation-distance set. Vanilla still counts it through `getFullChunk`.
        assert!(
            world
                .active_chunks
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_empty()
        );
        let entity: Arc<dyn EntityBase> = from_type(
            &EntityType::ZOMBIE,
            Vector3::new(8.0, 64.0, 8.0),
            &world,
            Uuid::new_v4(),
        );
        let entities = ArcSwap::from_pointee(vec![entity]);

        let state = SpawnState::new(289, &entities, &world);

        assert_eq!(
            state.mob_category_counts.0[MobCategory::MONSTER.id].load(Relaxed),
            1
        );
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn spawn_accounting_only_removes_a_registered_mob()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::{ai::test_support::world, r#type::from_type};

        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let count = || {
            world.spawn_state.load().mob_category_counts.0[MobCategory::MONSTER.id].load(Relaxed)
        };
        let zombie = || {
            from_type(
                &EntityType::ZOMBIE,
                Vector3::new(8.0, 64.0, 8.0),
                &world,
                Uuid::new_v4(),
            )
        };
        let initial = count();

        let removed_first = zombie();
        removed_first.get_entity().remove();
        world.add_entity_silent(removed_first.clone());
        assert!(
            world
                .get_entity_by_id(removed_first.get_entity().entity_id)
                .is_none()
        );
        assert_eq!(count(), initial);

        let registered = zombie();
        world.add_entity_silent(registered.clone());
        assert_eq!(count(), initial + 1);
        registered.get_entity().remove();
        assert!(
            world
                .get_entity_by_id(registered.get_entity().entity_id)
                .is_none()
        );
        assert_eq!(count(), initial);
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn spawn_accounting_removes_an_axolotl_that_mounted_after_registration()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::{ai::test_support::world, r#type::from_type};

        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let position = Vector3::new(8.0, 64.0, 8.0);
        let axolotl = from_type(&EntityType::AXOLOTL, position, &world, Uuid::new_v4());
        let boat = from_type(&EntityType::OAK_BOAT, position, &world, Uuid::new_v4());
        let count = || {
            world.spawn_state.load().mob_category_counts.0[EntityType::AXOLOTL.category.id]
                .load(Relaxed)
        };
        let initial = count();

        world.add_entity_silent(boat.clone());
        world.add_entity_silent(axolotl.clone());
        assert_eq!(count(), initial + 1);
        boat.get_entity()
            .add_passenger_silently(boat.clone(), axolotl.clone());
        assert!(
            axolotl
                .get_mob()
                .is_some_and(crate::entity::mob::Mob::requires_custom_persistence)
        );

        axolotl.get_entity().remove();
        assert_eq!(count(), initial);
        assert!(!boat.get_entity().has_passengers());
        assert!(
            world
                .get_entity_by_id(axolotl.get_entity().entity_id)
                .is_none()
        );
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn concurrent_registration_and_removal_leave_no_spawn_count()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::{ai::test_support::world, r#type::from_type};

        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let count = || {
            world.spawn_state.load().mob_category_counts.0[MobCategory::MONSTER.id].load(Relaxed)
        };
        let initial = count();
        for _ in 0..16 {
            let zombie = from_type(
                &EntityType::ZOMBIE,
                Vector3::new(8.0, 64.0, 8.0),
                &world,
                Uuid::new_v4(),
            );
            let start = std::sync::Barrier::new(2);
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    start.wait();
                    world.add_entity_silent(zombie.clone());
                });
                start.wait();
                zombie.get_entity().remove();
            });
            assert!(
                world
                    .get_entity_by_id(zombie.get_entity().entity_id)
                    .is_none()
            );
            assert_eq!(count(), initial);
        }
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn spawn_accounting_removes_the_original_charge_and_local_cap_after_movement()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::{ai::test_support::world, r#type::from_type};

        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let origin = Vector3::new(8.0, 64.0, 8.0);
        let destination = origin.add_raw(320.0, 0.0, 0.0);
        let player_id = 1;
        let state = SpawnState {
            local_mob_cap_calculator: LocalMobCapCalculator {
                active_players: Some(Arc::from([ActiveSpawnPlayer {
                    entity_id: player_id,
                    chunk_pos: Vector2::new(0, 0),
                    pos: origin,
                }])),
                ..LocalMobCapCalculator::default()
            },
            ..SpawnState::empty()
        };
        let skeleton = from_type(&EntityType::SKELETON, origin, &world, Uuid::new_v4());
        let base = skeleton.get_entity();
        base.current_biome.store(Arc::new(&Biome::SOUL_SAND_VALLEY));
        let local_count = || {
            state
                .local_mob_cap_calculator
                .player_mob_counts
                .get(&player_id)
                .map_or(0, |counts| counts.0[MobCategory::MONSTER.id].load(Relaxed))
        };
        let has_charge = || {
            !state
                .spawn_potential
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_empty()
        };

        state.add_entity(&world, skeleton.as_ref());
        assert!(has_charge());
        assert_eq!(local_count(), 1);
        let original_chunk = base.chunk_pos.load();
        base.set_pos(destination);
        assert_ne!(base.chunk_pos.load(), original_chunk);

        state.remove_entity(&world, skeleton.as_ref());
        assert!(!has_charge());
        assert_eq!(local_count(), 0);
        world.level.shutdown().await;
        Ok(())
    }

    #[test]
    fn potential_change_is_finite_beyond_i32_range() {
        let origin = BlockPos::new(0, 64, 0);
        for (far, distance) in [
            (BlockPos::new(46_342, 64, 0), 46_342.0),
            (
                BlockPos::new(40_000, 64, 40_000),
                40_000f64.hypot(40_000f64),
            ),
        ] {
            let change = PointCharge(far, 1.0).get_potential_change(&origin);

            assert_eq!(change, 1.0 / distance, "wrong potential for {far:?}");
        }
    }

    #[test]
    fn vanilla_spawn_floor_predicates_are_preserved() {
        for (block, entity_type, expected) in [
            (&Block::BEDROCK, &EntityType::CREEPER, false),
            (&Block::STONE, &EntityType::CREEPER, true),
            (&Block::GLASS, &EntityType::CREEPER, false),
            (&Block::OAK_LEAVES, &EntityType::OCELOT, true),
            (&Block::OAK_LEAVES, &EntityType::CREEPER, false),
            (&Block::ICE, &EntityType::POLAR_BEAR, true),
            (&Block::ICE, &EntityType::CREEPER, false),
            (&Block::MAGMA_BLOCK, &EntityType::BLAZE, true),
            (&Block::MAGMA_BLOCK, &EntityType::CREEPER, false),
            (&Block::JACK_O_LANTERN, &EntityType::CREEPER, true),
        ] {
            assert_eq!(
                is_valid_spawn_floor(block.default_state, entity_type),
                expected,
                "{}",
                block.name
            );
        }
    }

    #[test]
    fn spawners_are_picked_by_weight() {
        use rand::{SeedableRng, rngs::StdRng};

        let spawner = |r#type, weight| Spawner {
            r#type,
            min_count: 1,
            max_count: 1,
            weight,
        };
        let mut rng = StdRng::seed_from_u64(0);

        let spawners = [
            spawner("minecraft:common", 99),
            spawner("minecraft:rare", 1),
        ];
        let rare = (0..10_000)
            .filter(|_| {
                choose_spawner(&spawners, &mut rng).map(|s| s.r#type) == Some("minecraft:rare")
            })
            .count();
        // Expect about 100; a uniform pick would give about 5000.
        assert!(
            (50..=150).contains(&rare),
            "rare spawner picked {rare} times"
        );

        let spawners = [
            spawner("minecraft:never", 0),
            spawner("minecraft:always", 1),
        ];
        for _ in 0..1_000 {
            assert_eq!(
                choose_spawner(&spawners, &mut rng).map(|s| s.r#type),
                Some("minecraft:always")
            );
        }
        assert!(choose_spawner(&spawners[..1], &mut rng).is_none());
        assert!(choose_spawner(&[], &mut rng).is_none());
    }
}
