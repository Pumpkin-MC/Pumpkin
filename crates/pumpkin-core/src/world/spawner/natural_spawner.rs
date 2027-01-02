use crate::block::PathComputationType;
use crate::block::blocks::campfire::CampfireBlock;
use crate::entity::mob::spawn::{EntitySpawnReason, SpawnRuleLevel, finalize_spawn};
use crate::entity::r#type::{check_spawn_rules, from_type};
use crate::entity::{Entity, EntityBase};
use crate::world::{World, player_search};

use dashmap::DashMap;
use pumpkin_data::biome::Spawner;
use pumpkin_data::chunk::Biome;
use pumpkin_data::entity::{EntityType, MobCategory, SpawnLocation};
use pumpkin_data::fluid::Fluid;
use pumpkin_data::tag::Block::{MINECRAFT_FIRE, MINECRAFT_PREVENT_MOB_SPAWNING_INSIDE};
use pumpkin_data::tag::Fluid::{MINECRAFT_LAVA, MINECRAFT_WATER};
use pumpkin_data::tag::Taggable;
use pumpkin_data::tag::WorldgenBiome::MINECRAFT_REDUCE_WATER_AMBIENT_SPAWNS;
use pumpkin_data::{Block, BlockDirection, BlockState, SpawnFloorPredicate};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::get_section_cord;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector2::Vector2;
use pumpkin_util::math::vector3::{Axis, Vector3};
use pumpkin_util::{Difficulty, GameMode};
use pumpkin_world::chunk::{ChunkData, ChunkHeightmapType};
use pumpkin_world::generation::entity::{GeneratedEntity, GenerationSpawn};
use pumpkin_world::generation::proto_chunk::GenerationCache;
use pumpkin_world::world::BlockAccessor;
use rand::seq::IndexedRandom;
use rand::{RngExt, rng};
use rustc_hash::{FxBuildHasher, FxHashMap, FxHashSet};
use std::fmt;
use std::ops::Range;
use std::sync::atomic::{AtomicI32, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use uuid::Uuid;

const MAGIC_NUMBER: i32 = 17 * 17;

pub(crate) const SPAWN_DISTANCE_CHUNK: u8 = 8;
const SPAWN_RADIUS: f64 = SPAWN_DISTANCE_CHUNK as f64 * 16.0;

const CATEGORIES: usize = MobCategory::SPAWNING_CATEGORIES.len();

pub struct MobCounts([AtomicI32; CATEGORIES]);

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
    chunk_pos: Vector2<i32>,
    pos: Vector3<f64>,
}

/// Non-spectators at the start of a spawning pass. Sorting along the axis
/// where players are most spread out lets nearby chunks skip distant players.
#[derive(Clone)]
struct SpawnPlayers {
    players: Arc<[ActiveSpawnPlayer]>,
    sorted_by: Option<Axis>,
    nearby: DashMap<Vector2<i32>, Arc<[Range<usize>]>>,
}

impl SpawnPlayers {
    fn new(mut players: Vec<ActiveSpawnPlayer>) -> Self {
        let sorted_by = (players.len() >= player_search::MIN_PLAYERS_TO_SORT)
            .then(|| player_search::sort_by_position(&mut players, |p| p.pos));
        Self {
            players: players.into(),
            sorted_by,
            nearby: DashMap::new(),
        }
    }

    fn for_world(world: &World) -> Self {
        let players = world.players.load();
        let mut active = Vec::with_capacity(players.len());
        for player in players.iter() {
            if player.gamemode.load() == GameMode::Spectator {
                continue;
            }
            let pos = player.get_entity().pos.load();
            active.push(ActiveSpawnPlayer {
                chunk_pos: BlockPos::floored_v(pos).chunk_position(),
                pos,
            });
        }
        Self::new(active)
    }

    fn nearest_distance_sq(&self, pos: &Vector3<f64>) -> Option<f64> {
        if let Some(axis) = self.sorted_by {
            return player_search::nearest_distance_sq(
                &self.players,
                pos.get_axis(axis),
                0.0,
                |p| p.pos.get_axis(axis),
                |p| Some(pos.squared_distance_to_vec(&p.pos)),
            );
        }
        let mut best = f64::MAX;
        for player in self.players.iter() {
            best = best.min(pos.squared_distance_to_vec(&player.pos));
        }
        (best < f64::MAX).then_some(best)
    }

    fn near_chunk(&self, chunk: Vector2<i32>) -> impl Iterator<Item = usize> + '_ {
        let center = chunk_center(chunk);
        let mut start = 0;
        let mut candidates = self.players.as_ref();
        if let Some(axis) = self.sorted_by {
            let origin = center.get_axis(axis);
            start = candidates.partition_point(|p| p.pos.get_axis(axis) < origin - SPAWN_RADIUS);
            candidates = &candidates[start..];
            let end = candidates.partition_point(|p| p.pos.get_axis(axis) < origin + SPAWN_RADIUS);
            candidates = &candidates[..end];
        }
        // Local mob caps use horizontal distance from the chunk center,
        // even when the nearest player is far above or below the spawn.
        candidates
            .iter()
            .enumerate()
            .filter_map(move |(offset, p)| {
                (chunk.x.abs_diff(p.chunk_pos.x) <= 9
                    && chunk.y.abs_diff(p.chunk_pos.y) <= 9
                    && center.squared_distance_to_vec_xz(p.pos) < SPAWN_RADIUS * SPAWN_RADIUS)
                    .then_some(start + offset)
            })
    }

    // Players within the spawn radius need not be adjacent in the sorted list.
    fn ranges(&self, chunk: Vector2<i32>) -> Arc<[Range<usize>]> {
        if let Some(ranges) = self.nearby.get(&chunk) {
            return ranges.clone();
        }
        self.nearby
            .entry(chunk)
            .or_insert_with(|| {
                let mut ranges: Vec<Range<usize>> = Vec::new();
                for index in self.near_chunk(chunk) {
                    if let Some(last) = ranges.last_mut()
                        && last.end == index
                    {
                        last.end += 1;
                    } else {
                        ranges.push(index..index + 1);
                    }
                }
                ranges.into()
            })
            .clone()
    }
}

fn chunk_center(chunk: Vector2<i32>) -> Vector3<f64> {
    Vector3::new(
        f64::from((chunk.x << 4) + 8),
        0.0,
        f64::from((chunk.y << 4) + 8),
    )
}

#[derive(Clone)]
pub struct LocalMobCapCalculator {
    players: MobCapPlayers,
}

#[derive(Clone)]
enum MobCapPlayers {
    Snapshot {
        roster: SpawnPlayers,
        counts: Box<[OnceLock<MobCounts>]>,
    },
    Live {
        counts: DashMap<i32, MobCounts>,
        nearby: DashMap<Vector2<i32>, Arc<[i32]>>,
    },
}

impl Default for LocalMobCapCalculator {
    fn default() -> Self {
        Self {
            players: MobCapPlayers::Live {
                counts: DashMap::new(),
                nearby: DashMap::new(),
            },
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

enum NearbyPlayers<'a> {
    Snapshot {
        counts: &'a [OnceLock<MobCounts>],
        ranges: Arc<[Range<usize>]>,
    },
    Live {
        counts: &'a DashMap<i32, MobCounts>,
        ids: Arc<[i32]>,
    },
}

impl NearbyPlayers<'_> {
    fn can_spawn(&self, category: &'static MobCategory) -> bool {
        match self {
            Self::Snapshot { counts, ranges } => ranges.iter().any(|range| {
                counts[range.clone()]
                    .iter()
                    .any(|slot| slot.get().is_none_or(|count| count.can_spawn(category)))
            }),
            Self::Live { counts, ids } => ids
                .iter()
                .any(|id| counts.get(id).is_none_or(|count| count.can_spawn(category))),
        }
    }
}

// A recount can sum range differences at the end. Live counts must reflect each spawn immediately.
struct MobCapRecount {
    roster: SpawnPlayers,
    changes: Vec<[i32; CATEGORIES]>,
}

impl MobCapRecount {
    fn new(roster: SpawnPlayers) -> Self {
        Self {
            changes: vec![[0; CATEGORIES]; roster.players.len() + 1],
            roster,
        }
    }

    fn add(&mut self, chunk: Vector2<i32>, category: &'static MobCategory) {
        for range in self.roster.ranges(chunk).iter() {
            self.changes[range.start][category.id] += 1;
            self.changes[range.end][category.id] -= 1;
        }
    }

    fn finish(self) -> LocalMobCapCalculator {
        let mut total = [0; CATEGORIES];
        let counts = self
            .changes
            .into_iter()
            .take(self.roster.players.len())
            .map(|changes| {
                for (count, delta) in total.iter_mut().zip(changes) {
                    *count += delta;
                }
                if total == [0; CATEGORIES] {
                    OnceLock::new()
                } else {
                    OnceLock::from(MobCounts(total.map(AtomicI32::new)))
                }
            })
            .collect();
        LocalMobCapCalculator {
            players: MobCapPlayers::Snapshot {
                roster: self.roster,
                counts,
            },
        }
    }
}

impl LocalMobCapCalculator {
    fn nearest_player_distance_sq(&self, world: &World, x: f64, y: f64, z: f64) -> Option<f64> {
        let pos = Vector3::new(x, y, z);
        match &self.players {
            MobCapPlayers::Snapshot { roster, .. } => roster.nearest_distance_sq(&pos),
            MobCapPlayers::Live { .. } => world.nearest_player_distance_sq(pos),
        }
    }

    fn fill_live_players(world: &World, chunk_pos: Vector2<i32>, out: &mut Vec<i32>) {
        let center = chunk_center(chunk_pos);
        for player in world.players.load().iter() {
            if player.gamemode.load() != GameMode::Spectator
                && center.squared_distance_to_vec_xz(player.position())
                    < SPAWN_RADIUS * SPAWN_RADIUS
            {
                out.push(player.entity_id());
            }
        }
    }

    fn get_players_near(&self, world: &World, chunk_pos: Vector2<i32>) -> NearbyPlayers<'_> {
        match &self.players {
            MobCapPlayers::Snapshot { roster, counts } => NearbyPlayers::Snapshot {
                counts,
                ranges: roster.ranges(chunk_pos),
            },
            MobCapPlayers::Live { counts, nearby } => {
                if let Some(ids) = nearby.get(&chunk_pos) {
                    return NearbyPlayers::Live {
                        counts,
                        ids: ids.clone(),
                    };
                }
                let mut ids = Vec::new();
                Self::fill_live_players(world, chunk_pos, &mut ids);
                let ids: Arc<[i32]> = ids.into();
                nearby.insert(chunk_pos, ids.clone());
                NearbyPlayers::Live { counts, ids }
            }
        }
    }

    pub fn add_mob(&self, chunk_pos: Vector2<i32>, world: &World, category: &'static MobCategory) {
        match self.get_players_near(world, chunk_pos) {
            NearbyPlayers::Snapshot { counts, ranges } => {
                for range in ranges.iter() {
                    for slot in &counts[range.clone()] {
                        // Publish the first count before a removal can decrement it.
                        let mut first = false;
                        let count = slot.get_or_init(|| {
                            first = true;
                            let count = MobCounts::default();
                            count.add(category);
                            count
                        });
                        if !first {
                            count.add(category);
                        }
                    }
                }
            }
            NearbyPlayers::Live { counts, ids } => {
                for &id in ids.iter() {
                    counts.entry(id).or_default().add(category);
                }
            }
        }
    }

    pub fn remove_mob(
        &self,
        chunk_pos: Vector2<i32>,
        world: &World,
        category: &'static MobCategory,
    ) {
        match self.get_players_near(world, chunk_pos) {
            NearbyPlayers::Snapshot { counts, ranges } => {
                for range in ranges.iter() {
                    for count in counts[range.clone()].iter().filter_map(OnceLock::get) {
                        count.remove(category);
                    }
                }
            }
            NearbyPlayers::Live { counts, ids } => {
                for id in ids.iter() {
                    if let Some(count) = counts.get(id) {
                        count.remove(category);
                    }
                }
            }
        }
    }

    pub fn can_spawn(
        &self,
        category: &'static MobCategory,
        world: &World,
        chunk_pos: Vector2<i32>,
    ) -> bool {
        self.get_players_near(world, chunk_pos).can_spawn(category)
    }

    fn eligible_category_mask(
        &self,
        categories: &[&'static MobCategory],
        chunk_pos: Vector2<i32>,
        players: &[i32],
    ) -> u32 {
        let mut wanted = 0u32;
        for category in categories {
            wanted |= 1u32 << category.id;
        }
        let mut eligible = 0u32;
        let mut check = |count: Option<&MobCounts>| {
            let Some(count) = count else {
                return true;
            };
            for category in categories {
                let bit = 1u32 << category.id;
                if (eligible & bit) == 0 && count.can_spawn(category) {
                    eligible |= bit;
                }
            }
            eligible == wanted
        };
        let all = match &self.players {
            MobCapPlayers::Snapshot { roster, counts } => {
                // A failed attempt need not allocate or cache the chunk's player ranges.
                let mut visit = |index: usize| check(counts[index].get());
                if let Some(ranges) = roster.nearby.get(&chunk_pos) {
                    ranges.iter().any(|range| range.clone().any(&mut visit))
                } else {
                    roster.near_chunk(chunk_pos).any(visit)
                }
            }
            MobCapPlayers::Live { counts, .. } => {
                players.iter().any(|id| check(counts.get(id).as_deref()))
            }
        };
        if all { wanted } else { eligible }
    }
}

#[derive(Debug, Clone, Copy)]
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

// Removal must undo the original charge even if the mob moved or became persistent.
#[derive(Clone, Copy)]
pub(in crate::world) struct CountedMob {
    category: &'static MobCategory,
    local: Option<Vector2<i32>>,
    charge: Option<PointCharge>,
}

type CountedMobs = FxHashMap<u64, CountedMob>;

impl CountedMob {
    pub(in crate::world) fn of(world: &World, entity: &dyn EntityBase) -> Option<Self> {
        let base = entity.get_entity();
        let kind = base.entity_type;
        if kind.category == &MobCategory::MISC {
            return None;
        }
        let mob = entity.get_mob();
        if let Some(mob) = mob
            && (mob.get_mob_entity().persistence_required.load(Relaxed)
                || mob.requires_custom_persistence())
        {
            return None;
        }
        let pos = base.block_pos.load();
        let charge = world
            .environment_attributes()
            .get_natural_mob_spawn_cost(kind, &pos)
            .map(|cost| PointCharge(pos, cost.charge));
        Some(Self {
            category: kind.category,
            local: (mob.is_some() || kind.mob).then(|| base.chunk_pos.load()),
            charge,
        })
    }
}

pub struct SpawnState {
    counted_mobs: Mutex<CountedMobs>,
    spawnable_chunk_count: i32,
    pub mob_category_counts: MobCounts,
    spawn_potential: PotentialCalculator,
    local_mob_cap_calculator: LocalMobCapCalculator,
}

impl Clone for SpawnState {
    fn clone(&self) -> Self {
        let counted_mobs = self
            .counted_mobs
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        Self {
            counted_mobs: Mutex::new(counted_mobs.clone()),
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
    /// Without a player snapshot the local cap check reads live positions,
    /// so it can only rule out a chunk when the spawn attempt runs.
    pub(in crate::world) fn has_nearby_player(&self, chunk: Vector2<i32>) -> bool {
        match &self.local_mob_cap_calculator.players {
            MobCapPlayers::Snapshot { roster, .. } => roster.near_chunk(chunk).next().is_some(),
            MobCapPlayers::Live { .. } => true,
        }
    }

    #[must_use]
    pub fn empty() -> Self {
        Self {
            counted_mobs: Mutex::default(),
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
        self.count_mob(world, entity.get_entity(), CountedMob::of(world, entity));
    }

    pub(in crate::world) fn count_mob(
        &self,
        world: &World,
        entity: &Entity,
        mob: Option<CountedMob>,
    ) {
        let Some(mob) = mob else {
            return;
        };
        let mut counted_mobs = self
            .counted_mobs
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let std::collections::hash_map::Entry::Vacant(entry) =
            counted_mobs.entry(entity.instance_id)
        else {
            return;
        };
        entry.insert(mob);
        if let Some(PointCharge(pos, charge)) = mob.charge {
            self.spawn_potential.add_charge(&pos, charge);
        }
        if let Some(chunk) = mob.local {
            self.local_mob_cap_calculator
                .add_mob(chunk, world, mob.category);
        }
        self.mob_category_counts.add(mob.category);
    }

    pub fn remove_entity(&self, world: &World, entity: &dyn EntityBase) {
        let key = entity.get_entity().instance_id;
        let mut counted_mobs = self
            .counted_mobs
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let Some(mob) = counted_mobs.remove(&key) else {
            return;
        };
        if let Some(PointCharge(pos, charge)) = mob.charge {
            self.spawn_potential.remove_charge(&pos, charge);
        }
        if let Some(chunk) = mob.local {
            self.local_mob_cap_calculator
                .remove_mob(chunk, world, mob.category);
        }
        self.mob_category_counts.remove(mob.category);
    }

    pub fn new(
        chunk_count: i32,
        entities: &crate::world::entities::EntityRegistry,
        world: &World,
    ) -> Self {
        Self::from_roster(chunk_count, &entities.load(), world)
    }

    pub(in crate::world) fn reconcile(
        &self,
        world: &World,
        previous: &Self,
        original: &[Arc<dyn EntityBase>],
        current: &[Arc<dyn EntityBase>],
    ) {
        let mut added: FxHashSet<_> = current
            .iter()
            .map(|actor| Arc::as_ptr(actor).addr())
            .collect();
        for actor in original {
            if !added.remove(&Arc::as_ptr(actor).addr()) {
                self.remove_entity(world, actor.as_ref());
            }
        }
        if !added.is_empty() {
            let counted_mobs = previous
                .counted_mobs
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            for actor in current {
                if added.contains(&Arc::as_ptr(actor).addr()) {
                    let base = actor.get_entity();
                    self.count_mob(world, base, counted_mobs.get(&base.instance_id).copied());
                }
            }
        }
    }

    pub(in crate::world) fn from_roster(
        chunk_count: i32,
        entities: &[Arc<dyn EntityBase>],
        world: &World,
    ) -> Self {
        let potential = PotentialCalculator::default();
        let mut local_mob_cap = MobCapRecount::new(SpawnPlayers::for_world(world));
        let counter = MobCounts::default();
        let mut counted_mobs = CountedMobs::with_capacity_and_hasher(entities.len(), FxBuildHasher);
        for entity in entities {
            let Some(mob) = CountedMob::of(world, entity.as_ref()) else {
                continue;
            };
            let std::collections::hash_map::Entry::Vacant(entry) =
                counted_mobs.entry(entity.get_entity().instance_id)
            else {
                continue;
            };
            entry.insert(mob);
            if let Some(PointCharge(pos, charge)) = mob.charge {
                potential.add_charge(&pos, charge);
            }
            if let Some(chunk) = mob.local {
                local_mob_cap.add(chunk, mob.category);
            }
            counter.add(mob.category);
        }
        Self {
            counted_mobs: Mutex::new(counted_mobs),
            spawnable_chunk_count: chunk_count,
            mob_category_counts: counter,
            spawn_potential: potential,
            local_mob_cap_calculator: local_mob_cap.finish(),
        }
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
        world
            .environment_attributes()
            .get_natural_mob_spawn_cost(entity_type, pos)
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

/// Reusable world-level data hoisted outside the per-chunk natural spawning loop.
pub struct SpawnPassContext {
    pub border: crate::world::border::Worldborder,
    pub spawn_pos: Option<Vector3<f64>>,
    pub nearby_players_scratch: Vec<i32>,
    pub refresh_on_spawn: bool,
}

impl SpawnPassContext {
    #[must_use]
    pub fn for_world(world: &World, border: crate::world::border::Worldborder) -> Self {
        let level_info = world.level_info.load();
        let spawn_pos = (level_info.spawn_dimension == world.dimension.minecraft_name).then(|| {
            Vector3::new(
                f64::from(level_info.spawn_x),
                f64::from(level_info.spawn_y) + 0.5,
                f64::from(level_info.spawn_z),
            )
        });
        Self {
            border,
            spawn_pos,
            nearby_players_scratch: Vec::with_capacity(8),
            refresh_on_spawn: false,
        }
    }

    pub fn refresh(&mut self, world: &World) {
        self.border = world
            .worldborder
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let level_info = world.level_info.load();
        self.spawn_pos =
            (level_info.spawn_dimension == world.dimension.minecraft_name).then(|| {
                Vector3::new(
                    f64::from(level_info.spawn_x),
                    f64::from(level_info.spawn_y) + 0.5,
                    f64::from(level_info.spawn_z),
                )
            });
    }
}

pub fn spawn_for_chunk(
    world: &Arc<World>,
    chunk_pos: Vector2<i32>,
    chunk: &Arc<ChunkData>,
    spawn_state: &SpawnState,
    spawn_list: &Vec<&'static MobCategory>,
    is_thundering: bool,
) {
    let border = world
        .worldborder
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let mut ctx = SpawnPassContext::for_world(world, border);
    spawn_for_chunk_with_context(
        world,
        chunk_pos,
        chunk,
        spawn_state,
        spawn_list,
        is_thundering,
        &mut ctx,
    );
}

pub fn spawn_for_chunk_with_context(
    world: &Arc<World>,
    chunk_pos: Vector2<i32>,
    chunk: &Arc<ChunkData>,
    spawn_state: &SpawnState,
    spawn_list: &Vec<&'static MobCategory>,
    is_thundering: bool,
    ctx: &mut SpawnPassContext,
) {
    if spawn_list.is_empty() {
        return;
    }
    let caps = &spawn_state.local_mob_cap_calculator;
    if let MobCapPlayers::Live { nearby, .. } = &caps.players {
        let players = &mut ctx.nearby_players_scratch;
        players.clear();
        if let Some(ids) = nearby.get(&chunk_pos) {
            players.extend_from_slice(ids.value());
        } else {
            LocalMobCapCalculator::fill_live_players(world, chunk_pos, players);
        }
    }
    let mut eligible_mask =
        caps.eligible_category_mask(spawn_list, chunk_pos, &ctx.nearby_players_scratch);
    if eligible_mask == 0 {
        return;
    }
    let mut mask_valid = true;
    let mut rand_gen = rng();
    for category in spawn_list {
        if !mask_valid {
            eligible_mask =
                caps.eligible_category_mask(spawn_list, chunk_pos, &ctx.nearby_players_scratch);
            mask_valid = true;
            if eligible_mask == 0 {
                return;
            }
        }
        if (eligible_mask & (1u32 << category.id)) == 0 {
            continue;
        }
        let random_pos = get_random_pos_within_rng(world.min_y, chunk_pos, chunk, &mut rand_gen);
        if random_pos.0.y > world.min_y
            && spawn_category_for_position_with(
                category,
                world,
                random_pos,
                chunk_pos,
                chunk,
                spawn_state,
                is_thundering,
                &ctx.border,
                ctx.spawn_pos,
            )
        {
            // A spawn (e.g. a baby zombie creating a chicken jockey) can fill another
            // category's local cap or trigger a mount callback that updates world state
            // before the remaining categories run.
            mask_valid = false;
            if ctx.refresh_on_spawn {
                ctx.refresh(world);
            }
        }
    }
}

pub fn get_random_pos_within(
    min_y: i32,
    chunk_pos: &Vector2<i32>,
    chunk: &Arc<ChunkData>,
) -> BlockPos {
    let mut rng = rng();
    get_random_pos_within_rng(min_y, *chunk_pos, chunk, &mut rng)
}

fn get_random_pos_within_rng(
    min_y: i32,
    chunk_pos: Vector2<i32>,
    chunk: &Arc<ChunkData>,
    rng: &mut impl rand::Rng,
) -> BlockPos {
    let x = (chunk_pos.x << 4) + rng.random_range(0..16);
    let z = (chunk_pos.y << 4) + rng.random_range(0..16);
    let temp_y = chunk
        .heightmap
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(ChunkHeightmapType::WorldSurface, x, z, chunk.section.min_y)
        + 1;
    let y = rng.random_range(min_y..=temp_y.max(min_y));
    BlockPos::new(x, y, z)
}

struct SpawnRegion<'a> {
    world: &'a World,
    cache: &'a dyn GenerationCache,
}

impl BlockAccessor for SpawnRegion<'_> {
    fn get_block(&self, position: &BlockPos) -> &'static Block {
        BlockAccessor::get_block(self.cache, position)
    }

    fn get_block_state(&self, position: &BlockPos) -> &'static BlockState {
        BlockAccessor::get_block_state(self.cache, position)
    }

    fn get_block_state_id(&self, position: &BlockPos) -> pumpkin_data::BlockStateId {
        BlockAccessor::get_block_state_id(self.cache, position)
    }

    fn get_block_and_state(&self, position: &BlockPos) -> (&'static Block, &'static BlockState) {
        BlockAccessor::get_block_and_state(self.cache, position)
    }
}

impl SpawnRuleLevel for SpawnRegion<'_> {
    fn world(&self) -> &World {
        self.world
    }

    fn get_sky_light_level(&self, pos: &BlockPos) -> u8 {
        self.cache.get_sky_light_level(pos)
    }

    fn get_block_light_level(&self, pos: &BlockPos) -> u8 {
        self.cache.get_block_light_level(pos)
    }

    fn get_sky_darken(&self) -> u8 {
        0
    }

    fn get_biome(&self, pos: &BlockPos) -> &'static Biome {
        self.cache
            .get_biome_for_terrain_gen(pos.0.x, pos.0.y, pos.0.z)
    }
}

/// Chooses the initial passive creature spawns from generated terrain.
pub fn generate_mob_spawns(
    world: &Arc<World>,
    cache: &mut dyn GenerationCache,
    biome: &'static Biome,
    chunk_x: i32,
    chunk_z: i32,
) -> Vec<GeneratedEntity> {
    let mut entities = Vec::new();
    let mut group = 0;
    let mob_settings = &biome.spawners;
    let creatures = &mob_settings.creature;

    if !creatures.iter().any(|s| s.weight > 0) || !world.level_info.load().game_rules.spawn_mobs {
        return entities;
    }

    let xo = chunk_x << 4;
    let zo = chunk_z << 4;
    let cache: &dyn GenerationCache = cache;
    let region = SpawnRegion { world, cache };
    let mut rng = rng();

    while rng.random::<f32>() < biome.creature_spawn_probability {
        let Some(spawner_data) = choose_spawner(creatures, &mut rng) else {
            continue;
        };

        let count = spawner_data.min_count
            + rng.random_range(0..=(spawner_data.max_count - spawner_data.min_count).max(0));
        let name = spawner_data
            .r#type
            .strip_prefix("minecraft:")
            .unwrap_or(spawner_data.r#type);
        let Some(entity_type) = EntityType::from_name(name) else {
            continue;
        };
        if !entity_type.allowed_in_peaceful
            && world.level_info.load().difficulty == Difficulty::Peaceful
        {
            continue;
        }

        let mut x = xo + rng.random_range(0..16);
        let mut z = zo + rng.random_range(0..16);
        let start_x = x;
        let start_z = z;

        let group_id = group;
        group += 1;
        for _ in 0..count {
            let mut success = false;

            for _ in 0..4 {
                if success {
                    break;
                }

                let pos = get_top_non_colliding_pos(world, cache, entity_type, x, z);

                if entity_type.summonable
                    && is_spawn_position_ok_cache(world, cache, &pos, entity_type)
                {
                    let width = f64::from(entity_type.dimension[0]);
                    let fx =
                        (f64::from(x)).clamp(f64::from(xo) + width, f64::from(xo) + 16.0 - width);
                    let fz =
                        (f64::from(z)).clamp(f64::from(zo) + width, f64::from(zo) + 16.0 - width);
                    let spawn_pos_f64 = Vector3::new(fx, f64::from(pos.0.y), fz);
                    let check_pos = BlockPos::new(fx.floor() as i32, pos.0.y, fz.floor() as i32);

                    let spawn_bb = entity_type.get_spawn_bounding_box(fx, f64::from(pos.0.y), fz);
                    let biome = region.get_biome(&check_pos);
                    let reason = EntitySpawnReason::ChunkGeneration(biome);
                    // WorldGenRegion has no live entities in its collision query.
                    if !region.is_space_empty(spawn_bb)
                        || !check_spawn_rules(entity_type, &region, &check_pos, false, reason)
                    {
                        continue;
                    }

                    let entity = from_type(entity_type, spawn_pos_f64, world, Uuid::new_v4());
                    entity
                        .get_entity()
                        .set_rotation(rng.random::<f32>() * 360.0, 0.0);
                    if entity.get_mob().is_some_and(|mob| {
                        mob.check_spawn_rules(&region) && mob.check_spawn_obstruction(&region)
                    }) {
                        let mut nbt = NbtCompound::new();
                        entity.write_nbt(&mut nbt);
                        entities.push(GeneratedEntity {
                            nbt,
                            biome,
                            spawn: GenerationSpawn::Mob { group: group_id },
                        });
                        success = true;
                    }
                }

                x += rng.random_range(0..5) - rng.random_range(0..5);
                z += rng.random_range(0..5) - rng.random_range(0..5);
                while x < xo || x >= xo + 16 || z < zo || z >= zo + 16 {
                    x = start_x + rng.random_range(0..5) - rng.random_range(0..5);
                    z = start_z + rng.random_range(0..5) - rng.random_range(0..5);
                }
            }
        }
    }
    entities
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

    adjust_spawn_position_cache(world, cache, pos, entity_type)
}

pub fn adjust_spawn_position_cache(
    world: &World,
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

        if world.block_registry.is_pathfindable(
            Block::from_state_id(state.id),
            state,
            PathComputationType::Land,
        ) {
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

#[inline]
fn get_block_state_cached_or_world(
    world: &World,
    cached: Option<(Vector2<i32>, &Arc<ChunkData>)>,
    pos: &BlockPos,
) -> &'static BlockState {
    if let Some((chunk_pos, chunk)) = cached
        && pos.chunk_position() == chunk_pos
    {
        chunk
            .section
            .get_block_absolute_y((pos.0.x & 15) as usize, pos.0.y, (pos.0.z & 15) as usize)
            .map_or(Block::AIR.default_state, BlockState::from_id)
    } else {
        world.get_block_state(pos)
    }
}

pub fn spawn_category_for_position(
    category: &'static MobCategory,
    world: &Arc<World>,
    pos: BlockPos,
    chunk_pos: &Vector2<i32>,
    spawn_state: &SpawnState,
    is_thundering: bool,
) {
    let Some(chunk) = world.level.read_chunk_sync(chunk_pos, Arc::clone) else {
        return;
    };
    let border = world
        .worldborder
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let ctx = SpawnPassContext::for_world(world, border);
    let _ = spawn_category_for_position_with(
        category,
        world,
        pos,
        *chunk_pos,
        &chunk,
        spawn_state,
        is_thundering,
        &ctx.border,
        ctx.spawn_pos,
    );
}

#[expect(clippy::too_many_arguments)]
#[allow(clippy::too_many_lines)]
fn spawn_category_for_position_with(
    category: &'static MobCategory,
    world: &Arc<World>,
    pos: BlockPos,
    chunk_pos: Vector2<i32>,
    chunk: &Arc<ChunkData>,
    spawn_state: &SpawnState,
    is_thundering: bool,
    border: &crate::world::border::Worldborder,
    spawn_pos: Option<Vector3<f64>>,
) -> bool {
    let y_start = pos.0.y;
    let state = get_block_state_cached_or_world(world, Some((chunk_pos, chunk)), &pos);
    if state.is_solid_block() {
        return false;
    }

    let mut rng = rng();
    let mut cluster_size = 0;

    for _ in 0..3 {
        let mut x = pos.0.x;
        let mut z = pos.0.z;
        let mut current_spawner: Option<(&'static Spawner, &'static EntityType)> = None;
        let mut max = (rng.random::<f32>() * 4.0).ceil() as i32;
        let mut group_size = 0;
        let mut group_data = None;
        let mut ll = 0;

        while ll < max {
            x += rng.random_range(0..6) - rng.random_range(0..6);
            z += rng.random_range(0..6) - rng.random_range(0..6);
            let check_pos = BlockPos::new(x, y_start, z);
            let xx = f64::from(x) + 0.5;
            let zz = f64::from(z) + 0.5;

            let nearest_player_distance_sq = spawn_state
                .local_mob_cap_calculator
                .nearest_player_distance_sq(world, xx, f64::from(y_start), zz);
            if let Some(player_distance_sq) = nearest_player_distance_sq
                && is_right_distance_to_player_and_spawn_point_with(
                    world,
                    &check_pos,
                    chunk_pos,
                    player_distance_sq,
                    border,
                    spawn_pos,
                )
            {
                // The first attempt picks a spawner from this exact position.
                // Later attempts can cross a biome or structure boundary.
                let (previous, entity_type) = if let Some((spawner, entity_type)) = current_spawner
                {
                    (Some(spawner), entity_type)
                } else {
                    let Some(spawner) = get_random_spawn_mob_at_with_rng_in_chunk(
                        world, chunk, category, &check_pos, &mut rng,
                    ) else {
                        break;
                    };
                    let name = spawner
                        .r#type
                        .strip_prefix("minecraft:")
                        .unwrap_or(spawner.r#type);
                    let Some(entity_type) = EntityType::from_name(name) else {
                        break;
                    };
                    max = spawner.min_count
                        + rng.random_range(0..=(spawner.max_count - spawner.min_count).max(0));
                    current_spawner = Some((spawner, entity_type));
                    (None, entity_type)
                };

                if check_pack_spawn_position(
                    world,
                    Some((chunk_pos, chunk)),
                    border,
                    &check_pos,
                    category,
                    entity_type,
                    previous,
                    player_distance_sq,
                    is_thundering,
                ) && spawn_state.can_spawn(entity_type, &check_pos, world)
                {
                    let spawn_pos_f64 = Vector3::new(xx, f64::from(y_start), zz);
                    let entity = from_type(entity_type, spawn_pos_f64, world, Uuid::new_v4());
                    entity
                        .get_entity()
                        .set_rotation(rng.random::<f32>() * 360.0, 0.0);

                    let is_valid_for_mob = entity.get_mob().is_none_or(|mob| {
                        let despawn_dist = f64::from(entity_type.category.despawn_distance);
                        !(player_distance_sq > despawn_dist * despawn_dist
                            && mob.remove_when_far_away(player_distance_sq))
                            && mob.check_spawn_rules(world.as_ref())
                            && mob.check_spawn_obstruction(world.as_ref())
                    });

                    if is_valid_for_mob {
                        group_data =
                            finalize_spawn(&entity, world, EntitySpawnReason::Natural, group_data);
                        cluster_size += 1;
                        group_size += 1;
                        let max_group_size_reached = entity
                            .get_mob()
                            .is_some_and(|mob| mob.is_max_group_size_reached(group_size));
                        entity.init_data_tracker();
                        world.track_spawned_entity(&entity, Some(spawn_state));
                        if cluster_size >= entity_type.limit_per_chunk {
                            return true;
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
    cluster_size > 0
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

fn is_right_distance_to_player_and_spawn_point_with(
    world: &World,
    pos: &BlockPos,
    chunk_pos: Vector2<i32>,
    nearest_player_distance_sq: f64,
    border: &crate::world::border::Worldborder,
    spawn_pos: Option<Vector3<f64>>,
) -> bool {
    if nearest_player_distance_sq <= 576.0 {
        return false;
    }

    if let Some(spawn) = spawn_pos {
        let dx = spawn.x - f64::from(pos.0.x);
        let dy = spawn.y - f64::from(pos.0.y);
        let dz = spawn.z - f64::from(pos.0.z);
        if dx * dx + dy * dy + dz * dz < 576.0 {
            return false;
        }
    }

    let chunk_x = get_section_cord(pos.0.x);
    let chunk_z = get_section_cord(pos.0.z);
    let target_chunk = Vector2::new(chunk_x, chunk_z);
    target_chunk == chunk_pos
        || (border.contains_chunk(chunk_x, chunk_z)
            && world
                .active_chunks
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .contains(&target_chunk))
}

#[must_use]
pub fn is_right_distance_to_player_and_spawn_point(
    world: &World,
    pos: &BlockPos,
    chunk_pos: &Vector2<i32>,
    nearest_player_distance_sq: f64,
) -> bool {
    let border = world
        .worldborder
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let level_info = world.level_info.load();
    let spawn_pos = (level_info.spawn_dimension == world.dimension.minecraft_name).then(|| {
        Vector3::new(
            f64::from(level_info.spawn_x),
            f64::from(level_info.spawn_y) + 0.5,
            f64::from(level_info.spawn_z),
        )
    });
    is_right_distance_to_player_and_spawn_point_with(
        world,
        pos,
        *chunk_pos,
        nearest_player_distance_sq,
        &border,
        spawn_pos,
    )
}

fn structure_spawn_override_at(
    bounds: &[pumpkin_world::chunk::ChunkStructureBounds],
    category: &'static MobCategory,
    pos: &BlockPos,
    below_is_nether_bricks: bool,
) -> Option<&'static [Spawner]> {
    use pumpkin_data::structures::{BoundingBoxType, Structure, StructureKeys};

    if category == &MobCategory::MONSTER
        && below_is_nether_bricks
        && bounds
            .iter()
            .any(|b| b.structure == StructureKeys::Fortress && b.bounding_box.contains_pos(&pos.0))
    {
        return Structure::FORTRESS
            .spawn_overrides
            .iter()
            .find(|o| o.category == &MobCategory::MONSTER)
            .map(|o| o.spawns);
    }

    for entry in bounds {
        let Some(override_entry) = Structure::get(&entry.structure)
            .spawn_overrides
            .iter()
            .find(|o| o.category == category)
        else {
            continue;
        };
        let in_bounds = match override_entry.bounding_box {
            BoundingBoxType::Full => entry.bounding_box.contains_pos(&pos.0),
            BoundingBoxType::Piece => entry.pieces.iter().any(|p| p.contains_pos(&pos.0)),
        };
        if in_bounds {
            return Some(override_entry.spawns);
        }
    }
    None
}

const fn biome_spawners(
    biome: &'static Biome,
    category: &'static MobCategory,
) -> &'static [Spawner] {
    let spawners = &biome.spawners;
    match category.id {
        id if id == MobCategory::MONSTER.id => spawners.monster,
        id if id == MobCategory::CREATURE.id => spawners.creature,
        id if id == MobCategory::AMBIENT.id => spawners.ambient,
        id if id == MobCategory::AXOLOTLS.id => spawners.axolotls,
        id if id == MobCategory::UNDERGROUND_WATER_CREATURE.id => {
            spawners.underground_water_creature
        }
        id if id == MobCategory::WATER_CREATURE.id => spawners.water_creature,
        id if id == MobCategory::WATER_AMBIENT.id => spawners.water_ambient,
        _ => spawners.misc,
    }
}

fn mobs_at_with(
    world: &World,
    chunk: Option<&Arc<ChunkData>>,
    category: &'static MobCategory,
    pos: &BlockPos,
) -> &'static [Spawner] {
    let override_fn = |bounds: &[pumpkin_world::chunk::ChunkStructureBounds]| {
        if bounds.is_empty() {
            return None;
        }
        let below_is_nether_bricks = category.id == MobCategory::MONSTER.id
            && bounds
                .iter()
                .any(|b| b.structure == pumpkin_data::structures::StructureKeys::Fortress)
            && world.get_block(&pos.down()).id == Block::NETHER_BRICKS.id;
        structure_spawn_override_at(bounds, category, pos, below_is_nether_bricks)
    };
    let structure_spawns = chunk.map_or_else(
        || world.level.with_structure_spawn_bounds(pos, override_fn),
        |chunk| {
            world
                .level
                .with_structure_spawn_bounds_in_chunk(chunk, pos, override_fn)
        },
    );
    if let Some(Some(spawns)) = structure_spawns {
        return spawns;
    }

    let biome = chunk.map_or_else(
        || world.get_biome(pos),
        |chunk| {
            world
                .level
                .try_get_biome_in_chunk(chunk, pos)
                .unwrap_or(&Biome::PLAINS)
        },
    );
    biome_spawners(biome, category)
}

fn mobs_at_in_chunk(
    world: &World,
    chunk: &Arc<ChunkData>,
    category: &'static MobCategory,
    pos: &BlockPos,
) -> &'static [Spawner] {
    mobs_at_with(world, Some(chunk), category, pos)
}

fn mobs_at(world: &World, category: &'static MobCategory, pos: &BlockPos) -> &'static [Spawner] {
    mobs_at_with(world, None, category, pos)
}

#[must_use]
pub fn can_spawn_mob_at(
    world: &World,
    category: &'static MobCategory,
    spawner: &Spawner,
    pos: &BlockPos,
) -> bool {
    let spawners = mobs_at(world, category, pos);
    let target = spawner
        .r#type
        .strip_prefix("minecraft:")
        .unwrap_or(spawner.r#type);
    spawners.iter().any(|s| {
        let name = s.r#type.strip_prefix("minecraft:").unwrap_or(s.r#type);
        name == target && s.min_count == spawner.min_count && s.max_count == spawner.max_count
    })
}

/// Picks a weighted random spawner for `category` at `block_pos`, checking structure spawn
/// overrides before falling back to the biome spawners.
#[must_use]
pub fn get_random_spawn_mob_at(
    world: &Arc<World>,
    category: &'static MobCategory,
    block_pos: &BlockPos,
) -> Option<&'static Spawner> {
    get_random_spawn_mob_at_with_rng(world, category, block_pos, &mut rng())
}

fn get_random_spawn_mob_at_with_rng_in_chunk<R: rand::Rng + ?Sized>(
    world: &Arc<World>,
    chunk: &Arc<ChunkData>,
    category: &'static MobCategory,
    block_pos: &BlockPos,
    rng: &mut R,
) -> Option<&'static Spawner> {
    if category == &MobCategory::WATER_AMBIENT {
        let biome = world
            .level
            .try_get_biome_in_chunk(chunk, block_pos)
            .unwrap_or(&Biome::PLAINS);
        if biome.has_tag(&MINECRAFT_REDUCE_WATER_AMBIENT_SPAWNS) && rng.random::<f32>() < 0.98f32 {
            return None;
        }
    }
    choose_spawner(mobs_at_in_chunk(world, chunk, category, block_pos), rng)
}

fn get_random_spawn_mob_at_with_rng<R: rand::Rng + ?Sized>(
    world: &Arc<World>,
    category: &'static MobCategory,
    block_pos: &BlockPos,
    rng: &mut R,
) -> Option<&'static Spawner> {
    if category == &MobCategory::WATER_AMBIENT
        && world
            .get_biome(block_pos)
            .has_tag(&MINECRAFT_REDUCE_WATER_AMBIENT_SPAWNS)
        && rng.random::<f32>() < 0.98f32
    {
        None
    } else {
        choose_spawner(mobs_at(world, category, block_pos), rng)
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

#[expect(clippy::too_many_arguments)]
fn check_pack_spawn_position(
    world: &Arc<World>,
    cached: Option<(Vector2<i32>, &Arc<ChunkData>)>,
    border: &crate::world::border::Worldborder,
    block_pos: &BlockPos,
    category: &'static MobCategory,
    entity_type: &'static EntityType,
    previous: Option<&Spawner>,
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
    // Reject unsuitable blocks before looking up the pack's biome and structure rules.
    if !entity_type.summonable
        || !is_spawn_position_ok_with(world, cached, border, block_pos, entity_type)
        || previous.is_some_and(|spawner| !can_spawn_mob_at(world, category, spawner, block_pos))
    {
        return false;
    }
    if !check_spawn_rules(
        entity_type,
        world.as_ref(),
        block_pos,
        is_thundering,
        EntitySpawnReason::Natural,
    ) {
        return false;
    }
    let spawn_bb = entity_type.get_spawn_bounding_box(
        f64::from(block_pos.0.x) + 0.5,
        f64::from(block_pos.0.y),
        f64::from(block_pos.0.z) + 0.5,
    );
    world.is_space_empty(spawn_bb) && world.no_entity_collision(None, spawn_bb)
}

fn is_spawn_position_ok_with(
    world: &Arc<World>,
    cached: Option<(Vector2<i32>, &Arc<ChunkData>)>,
    border: &crate::world::border::Worldborder,
    block_pos: &BlockPos,
    entity_type: &'static EntityType,
) -> bool {
    let within_bounds = border.contains_block(block_pos.0.x, block_pos.0.z);

    match entity_type.spawn_restriction.location {
        SpawnLocation::InLava => {
            within_bounds
                && Fluid::of_block_state(
                    get_block_state_cached_or_world(world, cached, block_pos).id,
                )
                .has_tag(&MINECRAFT_LAVA)
        }
        SpawnLocation::InWater => {
            if !within_bounds {
                return false;
            }
            let cur = get_block_state_cached_or_world(world, cached, block_pos);
            if !Fluid::of_block_state(cur.id).has_tag(&MINECRAFT_WATER) {
                return false;
            }
            let above_state = get_block_state_cached_or_world(world, cached, &block_pos.up());
            !above_state.is_solid_block()
        }
        SpawnLocation::OnGround => {
            if !within_bounds {
                return false;
            }
            let down = get_block_state_cached_or_world(world, cached, &block_pos.down());
            if !is_valid_spawn_floor(down, entity_type) {
                return false;
            }
            let cur = get_block_state_cached_or_world(world, cached, block_pos);
            if !is_valid_empty_spawn_block(
                world.as_ref(),
                cur,
                Fluid::of_block_state(cur.id),
                entity_type,
            ) {
                return false;
            }
            let up = get_block_state_cached_or_world(world, cached, &block_pos.up());
            is_valid_empty_spawn_block(
                world.as_ref(),
                up,
                Fluid::of_block_state(up.id),
                entity_type,
            )
        }
        SpawnLocation::Unrestricted => true,
    }
}

#[must_use]
pub fn is_valid_spawn_position_for_type(
    world: &Arc<World>,
    block_pos: &BlockPos,
    category: &'static MobCategory,
    entity_type: &'static EntityType,
    spawner: &Spawner,
    distance: f64,
    is_thundering: bool,
) -> bool {
    let border = world
        .worldborder
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    check_pack_spawn_position(
        world,
        None,
        &border,
        block_pos,
        category,
        entity_type,
        Some(spawner),
        distance,
        is_thundering,
    )
}

#[must_use]
pub fn is_spawn_position_ok(
    world: &Arc<World>,
    block_pos: &BlockPos,
    entity_type: &'static EntityType,
) -> bool {
    let border = world
        .worldborder
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    is_spawn_position_ok_with(world, None, &border, block_pos, entity_type)
}

#[must_use]
pub fn is_spawn_position_ok_cache(
    world: &World,
    cache: &dyn GenerationCache,
    block_pos: &BlockPos,
    entity_type: &'static EntityType,
) -> bool {
    let pos_vec = block_pos.0;
    let state = GenerationCache::get_block_state(cache, &pos_vec).to_state();
    let within_bounds = world
        .worldborder
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .contains_block(block_pos.0.x, block_pos.0.z);

    match entity_type.spawn_restriction.location {
        SpawnLocation::InLava => {
            within_bounds && Fluid::of_block_state(state.id).has_tag(&MINECRAFT_LAVA)
        }
        SpawnLocation::InWater => {
            if !within_bounds {
                return false;
            }
            let above_pos = block_pos.up().0;
            let above_state = GenerationCache::get_block_state(cache, &above_pos).to_state();

            Fluid::of_block_state(state.id).has_tag(&MINECRAFT_WATER)
                && !above_state.is_solid_block()
        }
        SpawnLocation::OnGround => {
            if !within_bounds {
                return false;
            }
            let down_pos = block_pos.down().0;
            let up_pos = block_pos.up().0;

            let down = GenerationCache::get_block_state(cache, &down_pos).to_state();
            let up = GenerationCache::get_block_state(cache, &up_pos).to_state();

            let is_valid_spawn_below = is_valid_spawn_floor(down, entity_type);

            is_valid_spawn_below
                && is_valid_empty_spawn_block(
                    world,
                    state,
                    Fluid::of_block_state(state.id),
                    entity_type,
                )
                && is_valid_empty_spawn_block(world, up, Fluid::of_block_state(up.id), entity_type)
        }
        SpawnLocation::Unrestricted => true,
    }
}

#[must_use]
pub fn is_valid_empty_spawn_block(
    level: &dyn SpawnRuleLevel,
    state: &'static BlockState,
    fluid: &'static Fluid,
    entity_type: &'static EntityType,
) -> bool {
    if state.is_full_cube() {
        return false;
    }
    let block = Block::from_state_id(state.id);
    if level.world().block_registry.is_signal_source(block, state) {
        return false;
    }
    if fluid.id != Fluid::EMPTY.id {
        return false;
    }
    if block.has_tag(&MINECRAFT_PREVENT_MOB_SPAWNING_INSIDE) {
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

#[must_use]
pub(crate) fn is_block_dangerous(entity_type: &'static EntityType, state: &BlockState) -> bool {
    let block = Block::from_state_id(state.id);
    if block.has_tag(entity_type.immune_to) {
        return false;
    }
    if !entity_type.fire_immune && is_burning_block(block, state) {
        return true;
    }
    block.id == Block::WITHER_ROSE.id
        || block.id == Block::SWEET_BERRY_BUSH.id
        || block.id == Block::CACTUS.id
        || block.id == Block::POWDER_SNOW.id
}

fn is_burning_block(block: &Block, state: &BlockState) -> bool {
    block.has_tag(&MINECRAFT_FIRE)
        || block.id == Block::LAVA.id
        || block.id == Block::MAGMA_BLOCK.id
        || block.id == Block::LAVA_CAULDRON.id
        || CampfireBlock::is_lit_campfire(block, state.id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{ChangedTags, runs_alone};
    use pumpkin_data::block_properties::CampfireLikeProperties;
    use pumpkin_data::tag::{self, RegistryKey};

    #[test]
    fn a_tagged_campfire_that_cannot_be_lit_does_not_burn() {
        if !runs_alone() {
            return;
        }
        let ids = [Block::STONE.id.as_u16(), Block::CAMPFIRE.id.as_u16()];
        let _tags = ChangedTags::load(
            RegistryKey::Block,
            &[(&tag::Block::MINECRAFT_CAMPFIRES, &ids)],
        );
        assert!(!is_burning_block(&Block::STONE, Block::STONE.default_state));
        assert!(is_burning_block(
            &Block::CAMPFIRE,
            Block::CAMPFIRE.default_state
        ));
    }

    const fn spawn_player(pos: Vector3<f64>) -> ActiveSpawnPlayer {
        ActiveSpawnPlayer {
            chunk_pos: BlockPos::floored_v(pos).chunk_position(),
            pos,
        }
    }

    #[test]
    fn nearest_spawn_player_matches_a_full_scan_on_both_axes() {
        assert_eq!(
            SpawnPlayers::new(Vec::new()).nearest_distance_sq(&Vector3::new(0., 0., 0.)),
            None
        );
        for axis in Axis::horizontal() {
            let mut positions = Vec::new();
            for i in (-32..32).rev() {
                let mut pos = Vector3::new(8., f64::from(i * 3), 8.);
                pos.set_axis(axis, f64::from(i * 64));
                positions.push(pos);
            }
            positions.push(Vector3::new(0., 300., 0.));
            let players = SpawnPlayers::new(positions.iter().copied().map(spawn_player).collect());
            assert_eq!(players.sorted_by, Some(axis));
            for offset in [-5_000., -16.5, 0., 1., 32., 57., 5_000.] {
                for y in [-64., 64., 300.] {
                    let mut pos = Vector3::new(0., y, 0.);
                    pos.set_axis(axis, offset);
                    assert_eq!(
                        players.nearest_distance_sq(&pos),
                        Some(get_nearest_player(&pos, &positions))
                    );
                }
            }
        }
    }

    #[tokio::test]
    async fn local_mob_caps_follow_changes_to_the_same_group_of_players()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::ai::test_support::{java_sound_recipient, server};
        use pumpkin_data::dimension::Dimension;

        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (left, _left_peer) = java_sound_recipient(&server, &world, "Left")?;
        let (right, _right_peer) = java_sound_recipient(&server, &world, "Right")?;
        let (observer, _observer_peer) = java_sound_recipient(&server, &world, "Observer")?;
        left.get_entity().set_pos(Vector3::new(8., 64., 8.));
        right.get_entity().set_pos(Vector3::new(152., 300., 8.));
        observer.get_entity().set_pos(Vector3::new(88., 64., 8.));
        observer.gamemode.store(GameMode::Spectator);

        let category = &MobCategory::CREATURE;
        let shared = Vector2::new(4, 0);
        let west = Vector2::new(0, 0);
        let east = Vector2::new(9, 0);
        let snapshot = SpawnState::new(289, &world.entities, &world);
        for caps in [
            LocalMobCapCalculator::default(),
            snapshot.local_mob_cap_calculator,
        ] {
            assert!(!caps.can_spawn(category, &world, Vector2::new(5, 7)));
            let nearby = caps.get_players_near(&world, shared);
            caps.remove_mob(west, &world, category);
            for chunk in [west, east] {
                assert!(nearby.can_spawn(category));
                for _ in 0..category.max {
                    caps.add_mob(chunk, &world, category);
                }
                assert!(!caps.can_spawn(category, &world, chunk));
            }
            assert!(!nearby.can_spawn(category));
            let copy = caps.clone();
            caps.remove_mob(west, &world, category);
            assert!(nearby.can_spawn(category));
            assert!(!copy.can_spawn(category, &world, shared));
        }
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_moved_mob_releases_the_original_players_cap()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::{Entity, ai::test_support, passive::cow::CowEntity};
        use pumpkin_data::dimension::Dimension;

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (west, _west) = test_support::java_sound_recipient(&server, &world, "West")?;
        let (east, _east) = test_support::java_sound_recipient(&server, &world, "East")?;
        let start = Vector3::new(8., 64., 8.);
        let end = Vector3::new(520., 64., 8.);
        west.get_entity().set_pos(start);
        east.get_entity().set_pos(end);
        let category = EntityType::COW.category;
        let cows: Vec<Arc<dyn EntityBase>> = [start, end]
            .into_iter()
            .flat_map(|pos| std::iter::repeat_n(pos, category.max as usize))
            .map(|pos| {
                CowEntity::new(Entity::new(world.clone(), pos, &EntityType::COW))
                    as Arc<dyn EntityBase>
            })
            .collect();
        let state = SpawnState::from_roster(289, &cows, &world);
        let available =
            |x| state.can_spawn_for_category_local(&world, category, Vector2::new(x, 0));
        assert!(!available(0));
        assert!(!available(32));
        let first = &cows[0];
        first.get_entity().set_pos(end);
        state.remove_entity(&world, first.as_ref());
        assert!(available(0));
        assert!(!available(32));
        state.add_entity(&world, first.as_ref());
        first
            .get_mob()
            .unwrap()
            .get_mob_entity()
            .persistence_required
            .store(true, Relaxed);
        state.remove_entity(&world, first.as_ref());
        state.remove_entity(&world, first.as_ref());
        assert_eq!(
            state.mob_category_counts.0[category.id].load(Relaxed),
            category.max * 2 - 1
        );
        assert!(!available(32));
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn removal_uses_persistence_at_the_time_of_the_recount()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::{Entity, ai::test_support, passive::cow::CowEntity};

        let folder = tempfile::tempdir()?;
        let world = test_support::world(&folder);
        let first = CowEntity::new(Entity::new(
            world.clone(),
            Vector3::new(8., 64., 8.),
            &EntityType::COW,
        ));
        let persistent = &first
            .get_mob()
            .unwrap()
            .get_mob_entity()
            .persistence_required;
        let entities = crate::world::entities::EntityRegistry::default();
        entities.store(Arc::new(vec![first.clone()]));
        for counted in [true, false] {
            persistent.store(!counted, Relaxed);
            let state = SpawnState::new(289, &entities, &world);
            let counter = &state.mob_category_counts.0[EntityType::COW.category.id];
            assert_eq!(counter.load(Relaxed), i32::from(counted));
            persistent.store(counted, Relaxed);
            state.remove_entity(&world, first.as_ref());
            assert_eq!(counter.load(Relaxed), 0);
        }
        world.level.shutdown().await;
        Ok(())
    }

    #[test]
    fn a_crowded_spawn_recount_keeps_separate_runs_of_nearby_players() {
        let roster = SpawnPlayers::new(
            (0..500)
                .rev()
                .map(|i| {
                    let z = if i % 2 == 0 { 68. } else { -52. };
                    spawn_player(Vector3::new(8. + f64::from(i - 250) / 3., f64::from(i), z))
                })
                .collect(),
        );
        let center = Vector2::new(0, 0);
        assert_eq!(roster.ranges(center).len(), 1);
        let mobs = [
            (center, &MobCategory::MONSTER),
            (Vector2::new(0, 5), &MobCategory::CREATURE),
            (Vector2::new(6, 0), &MobCategory::MONSTER),
            (Vector2::new(6, 0), &MobCategory::CREATURE),
        ];
        let mut recount = MobCapRecount::new(roster);
        for (chunk, category) in mobs {
            recount.add(chunk, category);
        }
        let MobCapPlayers::Snapshot { roster, counts } = recount.finish().players else {
            panic!("A recount needs a player snapshot");
        };
        for (player, slot) in roster.players.iter().zip(counts) {
            let counts = slot.get().expect("Every player sees the central mob");
            for category in [&MobCategory::MONSTER, &MobCategory::CREATURE] {
                let expected = mobs
                    .iter()
                    .filter(|(chunk, group)| {
                        group.id == category.id
                            && chunk_center(*chunk).squared_distance_to_vec_xz(player.pos)
                                < 128. * 128.
                    })
                    .count();
                assert_eq!(
                    counts.0[category.id].load(Relaxed),
                    expected as i32,
                    "{:?}",
                    player.pos
                );
            }
        }
    }

    #[test]
    fn local_mob_caps_use_a_strict_horizontal_radius() {
        for axis in Axis::horizontal() {
            let mut players = Vec::new();
            for offset in [-128., -127.5, 127.5, 128.] {
                let mut pos = Vector3::new(8., 300., 8.);
                pos.set_axis(axis, 8. + offset);
                players.push(spawn_player(pos));
            }
            players.push(spawn_player(Vector3::new(108., 0., 108.)));
            let chunk = Vector2::new(0, 0);
            let small = SpawnPlayers::new(players.clone());
            assert_eq!(small.sorted_by, None);
            assert_eq!(small.near_chunk(chunk).collect::<Vec<_>>(), [1, 2]);
            for i in 5..64 {
                let mut pos = Vector3::new(8., 64., 8.);
                pos.set_axis(axis, -f64::from(100 * i));
                players.push(spawn_player(pos));
            }
            let large = SpawnPlayers::new(players);
            assert_eq!(large.sorted_by, Some(axis));
            let positions = large
                .near_chunk(chunk)
                .map(|i| large.players[i].pos)
                .collect::<Vec<_>>();
            assert_eq!(positions, [small.players[1].pos, small.players[2].pos]);
        }
    }

    #[tokio::test]
    async fn wolf_pack_uses_first_spawn_biome_before_chunk_load()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::{ai::test_support::world, mob::spawn::SpawnGroupData};
        use pumpkin_data::wolf_variant::WolfVariant;

        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let mut group = None;
        for (x, biome) in [(4.0, &Biome::GROVE), (8.0, &Biome::FOREST)] {
            let wolf = from_type(
                &EntityType::WOLF,
                Vector3::new(x, 64.0, 4.0),
                &world,
                Uuid::new_v4(),
            );
            group = finalize_spawn(
                &wolf,
                &world,
                EntitySpawnReason::ChunkGeneration(biome),
                group,
            );
            assert!(matches!(
                group,
                Some(SpawnGroupData::WolfPack(WolfVariant::Snowy))
            ));
        }
        world.level.shutdown().await;
        Ok(())
    }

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
        let entities = crate::world::entities::EntityRegistry::default();
        entities.store(Arc::new(vec![entity]));

        let state = SpawnState::new(289, &entities, &world);

        assert_eq!(
            state.mob_category_counts.0[MobCategory::MONSTER.id].load(Relaxed),
            1
        );
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn pack_crossing_into_a_neighbor_requires_the_whole_chunk_inside_the_border()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let pos = BlockPos::new(96, 64, 0);
        *world.active_chunks.write().map_err(|_| "active chunks")? =
            Arc::new(std::iter::once(pos.chunk_position()).collect());
        let allowed = || {
            is_right_distance_to_player_and_spawn_point(&world, &pos, &Vector2::new(5, 0), 625.0)
        };

        world.worldborder.lock().map_err(|_| "border")?.new_diameter = 200.0;
        assert!(!allowed());
        world.worldborder.lock().map_err(|_| "border")?.new_diameter = 224.0;
        assert!(allowed());
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn spawn_distance_uses_the_configured_respawn_dimension()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::ai::test_support::world_in_dimension;
        use pumpkin_data::dimension::Dimension;

        let folder = tempfile::tempdir()?;
        let world = world_in_dimension(&folder, Dimension::THE_NETHER.clone());
        let mut info = (**world.level_info.load()).clone();
        let pos = BlockPos::new(info.spawn_x, info.spawn_y, info.spawn_z);
        let allowed = || {
            is_right_distance_to_player_and_spawn_point(&world, &pos, &pos.chunk_position(), 625.0)
        };
        assert!(allowed());
        info.spawn_dimension = world.dimension.minecraft_name.to_owned();
        world.level_info.store(Arc::new(info));
        assert!(!allowed());
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn stationary_mob_uses_spawn_cost_from_newly_loaded_neighbor()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::{ai::test_support::world, r#type::from_type};
        use pumpkin_world::chunk::ChunkData;

        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        world
            .level
            .loaded_chunks
            .insert(Vector2::new(0, 0), ChunkData::empty_sync(0, 0));
        let pos = BlockPos::new(0, 64, 5);
        let mob: Arc<dyn EntityBase> = from_type(
            &EntityType::ENDERMAN,
            Vector3::new(0.5, 64.0, 5.5),
            &world,
            Uuid::new_v4(),
        );
        let entities = crate::world::entities::EntityRegistry::default();
        entities.store(Arc::new(vec![mob]));
        // Vanilla 26.4 BiomeManager with seed 0 selects quart (-1, 16, 0).
        let chunk = ChunkData::empty_sync(-1, 0);
        chunk
            .section
            .biome_sections
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)[8]
            .set(3, 0, 0, Biome::WARPED_FOREST.id);
        world.level.loaded_chunks.insert(Vector2::new(-1, 0), chunk);
        let state = SpawnState::new(289, &entities, &world);
        assert!(!state.can_spawn(&EntityType::ENDERMAN, &pos, &world));
        let mob = entities.load()[0].clone();
        mob.get_entity().set_pos(Vector3::new(128.0, 64.0, 5.5));
        state.remove_entity(&world, mob.as_ref());
        assert!(state.can_spawn(&EntityType::ENDERMAN, &pos, &world));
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

    #[test]
    fn structure_spawn_overrides_match_piece_and_full_bounds() {
        use pumpkin_data::structures::StructureKeys;
        use pumpkin_util::math::block_box::BlockBox;
        use pumpkin_world::chunk::ChunkStructureBounds;

        let fortress = [ChunkStructureBounds {
            structure: StructureKeys::Fortress,
            bounding_box: BlockBox::new(0, 40, 0, 31, 80, 31),
            pieces: Box::new([BlockBox::new(4, 50, 4, 12, 60, 12)]),
        }];

        // Inside a fortress piece: returns fortress monster overrides with 26.3 counts.
        let in_piece = structure_spawn_override_at(
            &fortress,
            &MobCategory::MONSTER,
            &BlockPos::new(8, 55, 8),
            false,
        )
        .expect("fortress piece override");
        let wither = in_piece
            .iter()
            .find(|s| s.r#type == "minecraft:wither_skeleton")
            .expect("wither skeleton");
        assert_eq!(
            (wither.weight, wither.min_count, wither.max_count),
            (8, 5, 5)
        );
        let skeleton = in_piece
            .iter()
            .find(|s| s.r#type == "minecraft:skeleton")
            .expect("skeleton");
        assert_eq!(
            (skeleton.weight, skeleton.min_count, skeleton.max_count),
            (2, 5, 5)
        );
        let blaze = in_piece
            .iter()
            .find(|s| s.r#type == "minecraft:blaze")
            .expect("blaze");
        assert_eq!((blaze.weight, blaze.min_count, blaze.max_count), (10, 2, 3));

        // Outside pieces but inside outer fortress bounds: only overrides on nether bricks.
        let outside_piece = BlockPos::new(20, 55, 20);
        assert!(
            structure_spawn_override_at(&fortress, &MobCategory::MONSTER, &outside_piece, false)
                .is_none()
        );
        assert!(
            structure_spawn_override_at(&fortress, &MobCategory::MONSTER, &outside_piece, true)
                .is_some()
        );

        // Ancient City full bounds suppresses monster spawning with an empty slice (not None).
        let ancient_city = [ChunkStructureBounds {
            structure: StructureKeys::AncientCity,
            bounding_box: BlockBox::new(0, -50, 0, 15, -20, 15),
            pieces: Box::new([]),
        }];
        let suppressed = structure_spawn_override_at(
            &ancient_city,
            &MobCategory::MONSTER,
            &BlockPos::new(5, -35, 5),
            false,
        );
        assert!(matches!(suppressed, Some(&[])));

        // Swamp hut piece overrides both monster (witch) and creature (cat).
        let swamp_hut = [ChunkStructureBounds {
            structure: StructureKeys::SwampHut,
            bounding_box: BlockBox::new(0, 60, 0, 10, 70, 10),
            pieces: Box::new([BlockBox::new(2, 62, 2, 8, 68, 8)]),
        }];
        let hut_monsters = structure_spawn_override_at(
            &swamp_hut,
            &MobCategory::MONSTER,
            &BlockPos::new(5, 64, 5),
            false,
        )
        .expect("swamp hut monster");
        assert_eq!(hut_monsters.len(), 1);
        assert_eq!(hut_monsters[0].r#type, "minecraft:witch");
        let hut_creatures = structure_spawn_override_at(
            &swamp_hut,
            &MobCategory::CREATURE,
            &BlockPos::new(5, 64, 5),
            false,
        )
        .expect("swamp hut creature");
        assert_eq!(hut_creatures.len(), 1);
        assert_eq!(hut_creatures[0].r#type, "minecraft:cat");
    }

    #[test]
    fn unlit_campfire_is_not_dangerous_for_spawning() {
        let mut unlit = CampfireLikeProperties::default(&Block::CAMPFIRE);
        unlit.lit = false;
        let unlit_state = BlockState::from_id(unlit.to_state_id(&Block::CAMPFIRE));

        let mut lit = CampfireLikeProperties::default(&Block::CAMPFIRE);
        lit.lit = true;
        let lit_state = BlockState::from_id(lit.to_state_id(&Block::CAMPFIRE));

        assert!(!is_block_dangerous(&EntityType::ZOMBIE, unlit_state));
        assert!(is_block_dangerous(&EntityType::ZOMBIE, lit_state));
        assert!(!is_block_dangerous(&EntityType::BLAZE, lit_state));
    }
}
