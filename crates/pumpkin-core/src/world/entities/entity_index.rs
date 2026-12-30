use std::sync::{Arc, Mutex, RwLock, Weak};

use crate::world::player_search::{MIN_PLAYERS_TO_SORT, PlayerPositions};
use pumpkin_data::entity::EntityType;
use pumpkin_util::math::{boundingbox::BoundingBox, vector3::Vector3};
use pumpkin_world::region::{RegionDirectory, RegionMember};
use rustc_hash::FxHashMap;
use tokio::sync::Notify;
use uuid::Uuid;

use crate::entity::EntityBase;
use crate::entity::mob::has_game_event_listener;
use crate::entity::player::Player;
use crossbeam::atomic::AtomicCell;

pub(in crate::world) type Registry = Vec<Arc<dyn EntityBase>>;
type PlayerRegistry = Vec<Arc<Player>>;
type Cell = [i32; 3];

pub(in crate::world) const CELL_SIZE: f64 = 4.0;
// This limits index allocation, not entity size or query coverage.
const MAX_ENTITY_CELLS: u64 = 64;

#[derive(Clone, Copy, PartialEq, Eq)]
struct CellRange {
    min: Cell,
    max: Cell,
}

impl CellRange {
    fn of(area: &BoundingBox) -> Option<Self> {
        let min = [area.min.x, area.min.y, area.min.z];
        let max = [area.max.x, area.max.y, area.max.z];
        if min
            .iter()
            .zip(max)
            .any(|(min, max)| !min.is_finite() || !max.is_finite() || *min > max)
        {
            return None;
        }
        Some(Self {
            min: min.map(|n| (n / CELL_SIZE).floor() as i32),
            max: max.map(|n| (n / CELL_SIZE).floor() as i32),
        })
    }

    fn count(self) -> u64 {
        self.min
            .into_iter()
            .zip(self.max)
            .fold(1u64, |count, (min, max)| {
                count.saturating_mul((i64::from(max) - i64::from(min) + 1) as u64)
            })
    }

    fn cells(self) -> impl Iterator<Item = Cell> {
        (self.min[0]..=self.max[0]).flat_map(move |x| {
            (self.min[1]..=self.max[1])
                .flat_map(move |y| (self.min[2]..=self.max[2]).map(move |z| [x, y, z]))
        })
    }

    fn contains(self, cell: Cell) -> bool {
        (0..3).all(|axis| self.min[axis] <= cell[axis] && cell[axis] <= self.max[axis])
    }
}

#[derive(Default)]
struct Index {
    registry: Weak<Registry>,
    slots: FxHashMap<i32, usize>,
    uuids: FxHashMap<Uuid, usize>,
    ranges: Vec<Option<CellRange>>,
    /// Copy of each entity's bounds, so exact tests skip the entity itself.
    bounds: Vec<AtomicCell<BoundingBox>>,
    types: Vec<&'static EntityType>,
    /// Mobs with game event listeners, in list order.
    listeners: Vec<usize>,
    // Parts can extend beyond the parent box. Keep them out of ticking and saving.
    parts: Vec<Weak<dyn EntityBase>>,
    cells: FxHashMap<Cell, Vec<usize>>,
    oversized: Vec<usize>,
}

impl Index {
    fn matches(&self, registry: &Arc<Registry>) -> bool {
        self.registry.as_ptr() == Arc::as_ptr(registry)
    }

    fn rebuild(&mut self, registry: &Arc<Registry>) {
        self.slots.clear();
        self.uuids.clear();
        self.ranges.clear();
        self.cells.clear();
        self.oversized.clear();
        self.types.clear();
        self.bounds.clear();
        self.listeners.clear();
        self.parts.clear();
        for (slot, registered) in registry.iter().enumerate() {
            let entity = registered.get_entity();
            self.slots.insert(entity.entity_id, slot);
            // The first in list order wins, like a linear search.
            self.uuids.entry(entity.entity_uuid).or_insert(slot);
            self.types.push(entity.entity_type);
            if let Some(mob) = registered.get_mob() {
                if has_game_event_listener(mob) {
                    self.listeners.push(slot);
                }
                mob.collect_sub_entities(&mut self.parts);
            }
            let bounds = entity.bounding_box.load();
            self.bounds.push(AtomicCell::new(bounds));
            let range = Self::entity_range(&bounds);
            self.ranges.push(range);
            self.insert(slot, range);
        }
        self.registry = Arc::downgrade(registry);
    }

    fn entity_range(area: &BoundingBox) -> Option<CellRange> {
        CellRange::of(area).filter(|range| range.count() <= MAX_ENTITY_CELLS)
    }

    fn insert(&mut self, slot: usize, range: Option<CellRange>) {
        if let Some(range) = range {
            for cell in range.cells() {
                self.cells.entry(cell).or_default().push(slot);
            }
        } else {
            self.oversized.push(slot);
        }
    }

    fn update(&mut self, entity_id: i32, area: &BoundingBox) {
        let Some(&slot) = self.slots.get(&entity_id) else {
            return;
        };
        self.bounds[slot].store(*area);
        let next = Self::entity_range(area);
        let previous = self.ranges[slot];
        if previous == next {
            return;
        }
        if let Some(previous) = previous {
            for cell in previous.cells() {
                if let std::collections::hash_map::Entry::Occupied(mut entry) =
                    self.cells.entry(cell)
                {
                    entry.get_mut().retain(|member| *member != slot);
                    if entry.get().is_empty() {
                        entry.remove();
                    }
                }
            }
        } else {
            self.oversized.retain(|member| *member != slot);
        }
        self.ranges[slot] = next;
        self.insert(slot, next);
    }

    fn intersects(&self, slot: usize, area: &BoundingBox) -> bool {
        area.intersects(&self.bounds[slot].load())
    }

    fn intersecting_slots(
        &self,
        area: &BoundingBox,
        matches: impl Fn(&'static EntityType) -> bool,
    ) -> Vec<usize> {
        let mut slots = self.candidates(area, matches);
        slots.retain(|&slot| self.intersects(slot, area));
        slots
    }

    /// Slots in registry order whose type passes `matches` and whose cells touch `area`.
    fn candidates(
        &self,
        area: &BoundingBox,
        matches: impl Fn(&'static EntityType) -> bool,
    ) -> Vec<usize> {
        let matches = |slot: &usize| matches(self.types[*slot]);
        let Some(range) = CellRange::of(area) else {
            return (0..self.types.len()).filter(matches).collect();
        };
        let mut slots: Vec<usize> = self.oversized.iter().copied().filter(matches).collect();
        if range.count() <= self.cells.len() as u64 {
            for cell in range.cells() {
                if let Some(members) = self.cells.get(&cell) {
                    slots.extend(members.iter().copied().filter(matches));
                }
            }
        } else {
            for (&cell, members) in &self.cells {
                if range.contains(cell) {
                    slots.extend(members.iter().copied().filter(matches));
                }
            }
        }
        // Keep the registry order, including entities spanning several cells.
        slots.sort_unstable();
        slots.dedup();
        slots
    }
}

#[derive(Default)]
struct PlayerIndex {
    positions: Option<PlayerPositions>,
    registry: Weak<PlayerRegistry>,
    slots: FxHashMap<i32, usize>,
    uuids: FxHashMap<Uuid, usize>,
    ranges: Vec<Option<CellRange>>,
    bounds: Vec<AtomicCell<BoundingBox>>,
    cells: FxHashMap<Cell, Vec<usize>>,
    oversized: Vec<usize>,
}

impl PlayerIndex {
    fn matches(&self, registry: &Arc<PlayerRegistry>) -> bool {
        self.registry.as_ptr() == Arc::as_ptr(registry)
    }

    fn rebuild(&mut self, registry: &Arc<PlayerRegistry>) {
        self.slots.clear();
        self.uuids.clear();
        self.ranges.clear();
        self.cells.clear();
        self.oversized.clear();
        self.bounds.clear();
        for (slot, player) in registry.iter().enumerate() {
            let entity = player.get_entity();
            self.slots.insert(entity.entity_id, slot);
            self.uuids.entry(player.gameprofile.id).or_insert(slot);
            let bounds = entity.bounding_box.load();
            self.bounds.push(AtomicCell::new(bounds));
            let range = Index::entity_range(&bounds);
            self.ranges.push(range);
            self.insert(slot, range);
        }
        self.positions = (registry.len() >= MIN_PLAYERS_TO_SORT).then(|| {
            PlayerPositions::new(registry.iter().map(|player| player.get_entity().pos.load()))
        });
        self.registry = Arc::downgrade(registry);
    }

    fn insert(&mut self, slot: usize, range: Option<CellRange>) {
        if let Some(range) = range {
            for cell in range.cells() {
                self.cells.entry(cell).or_default().push(slot);
            }
        } else {
            self.oversized.push(slot);
        }
    }

    fn update_position_in_cell(&self, slot: usize) -> bool {
        let Some(positions) = &self.positions else {
            return true;
        };
        self.registry.upgrade().is_none_or(|players| {
            positions.update_in_cell(slot, players[slot].get_entity().pos.load())
        })
    }

    fn update(&mut self, entity_id: i32, area: &BoundingBox) {
        let Some(&slot) = self.slots.get(&entity_id) else {
            return;
        };
        if let Some(positions) = &mut self.positions
            && let Some(players) = self.registry.upgrade()
        {
            positions.update(slot, players[slot].get_entity().pos.load());
        }
        self.bounds[slot].store(*area);
        let next = Index::entity_range(area);
        let previous = self.ranges[slot];
        if previous == next {
            return;
        }
        if let Some(previous) = previous {
            for cell in previous.cells() {
                if let std::collections::hash_map::Entry::Occupied(mut entry) =
                    self.cells.entry(cell)
                {
                    entry.get_mut().retain(|member| *member != slot);
                    if entry.get().is_empty() {
                        entry.remove();
                    }
                }
            }
        } else {
            self.oversized.retain(|member| *member != slot);
        }
        self.ranges[slot] = next;
        self.insert(slot, next);
    }

    fn intersects(&self, slot: usize, area: &BoundingBox) -> bool {
        area.intersects(&self.bounds[slot].load())
    }

    fn candidates(&self, area: &BoundingBox) -> Vec<usize> {
        let Some(range) = CellRange::of(area) else {
            return (0..self.bounds.len()).collect();
        };
        let mut slots: Vec<usize> = self.oversized.clone();
        if range.count() <= self.cells.len() as u64 {
            for cell in range.cells() {
                if let Some(members) = self.cells.get(&cell) {
                    slots.extend(members.iter().copied());
                }
            }
        } else {
            for (&cell, members) in &self.cells {
                if range.contains(cell) {
                    slots.extend(members.iter().copied());
                }
            }
        }
        slots.sort_unstable();
        slots.dedup();
        slots
    }
}

type PendingUuids = Mutex<FxHashMap<Uuid, Option<Arc<Notify>>>>;

/// Releases a reserved entity UUID when `World::add_entity_silent` finishes or unwinds.
pub struct PendingUuidGuard<'a> {
    pending_uuids: &'a PendingUuids,
    uuid: Uuid,
}

#[cfg(test)]
impl PendingUuidGuard<'_> {
    pub(in crate::world) fn has_waiters(&self) -> bool {
        self.pending_uuids
            .lock()
            .unwrap()
            .get(&self.uuid)
            .is_some_and(Option::is_some)
    }
}

impl Drop for PendingUuidGuard<'_> {
    fn drop(&mut self) {
        let waiters = self
            .pending_uuids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.uuid);
        if let Some(Some(waiters)) = waiters {
            waiters.notify_waiters();
        }
    }
}

/// Spatial index for the world's players and other entities.
pub struct EntityIndex {
    regions: Arc<RegionDirectory>,
    inner: RwLock<Index>,
    players: RwLock<PlayerIndex>,
    pending_uuids: PendingUuids,
}

impl EntityIndex {
    pub fn new(regions: Arc<RegionDirectory>) -> Self {
        Self {
            regions,
            inner: RwLock::default(),
            players: RwLock::default(),
            pending_uuids: Mutex::default(),
        }
    }

    /// Atomically reserves `uuid` if neither another pending registration nor `is_taken` owns it.
    pub fn try_claim_entity_uuid(
        &self,
        uuid: Uuid,
        is_taken: impl FnOnce() -> bool,
    ) -> Option<PendingUuidGuard<'_>> {
        let mut pending = self
            .pending_uuids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if pending.contains_key(&uuid) || is_taken() {
            return None;
        }
        pending.insert(uuid, None);
        drop(pending);
        Some(PendingUuidGuard {
            pending_uuids: &self.pending_uuids,
            uuid,
        })
    }

    // Subscribe under the same lock as release, so even a release before
    // the first poll of the notification wakes every waiting viewer.
    pub(in crate::world) async fn wait_for_uuid(&self, id: Uuid) {
        let released = {
            let mut pending = self
                .pending_uuids
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(waiters) = pending.get_mut(&id) else {
                return;
            };
            waiters
                .get_or_insert_with(Arc::default)
                .clone()
                .notified_owned()
        };
        released.await;
    }

    fn with_index<T>(&self, registry: &Arc<Registry>, query: impl FnOnce(&Index) -> T) -> T {
        let index = self
            .inner
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if index.matches(registry) {
            return query(&index);
        }
        drop(index);
        let mut index = self
            .inner
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !index.matches(registry) {
            index.rebuild(registry);
        }
        query(&index)
    }

    fn with_players<T>(
        &self,
        registry: &Arc<PlayerRegistry>,
        query: impl FnOnce(&PlayerIndex) -> T,
    ) -> T {
        let index = self
            .players
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if index.matches(registry) {
            return query(&index);
        }
        drop(index);
        let mut index = self
            .players
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !index.matches(registry) {
            index.rebuild(registry);
        }
        query(&index)
    }

    /// Each slot belongs to the registry used for this lookup. Keep that
    /// snapshot until the caller has collected the matching entities.
    pub fn query<'a>(
        &self,
        registry: &'a Arc<Registry>,
        area: BoundingBox,
    ) -> impl Iterator<Item = Arc<dyn EntityBase>> + use<'a> {
        let (slots, parts) = self.with_index(registry, |index| {
            let slots = index.intersecting_slots(&area, |_| true);
            let parts: Vec<_> = index
                .parts
                .iter()
                .filter_map(Weak::upgrade)
                .filter(|part| part.get_entity().bounding_box.load().intersects(&area))
                .collect();
            (slots, parts)
        });
        slots
            .into_iter()
            .map(move |slot| registry[slot].clone())
            .chain(parts)
    }

    pub(in crate::world) fn part_by_id(
        &self,
        registry: &Arc<Registry>,
        id: i32,
    ) -> Option<Arc<dyn EntityBase>> {
        self.with_index(registry, |index| {
            index
                .parts
                .iter()
                .filter_map(Weak::upgrade)
                .find(|part| part.get_entity().entity_id == id)
        })
    }

    /// Like [`Self::query`], limited to entity types that pass `matches`.
    pub fn query_types<'a, F: Fn(&'static EntityType) -> bool>(
        &self,
        registry: &'a Arc<Registry>,
        area: BoundingBox,
        matches: F,
    ) -> impl Iterator<Item = Arc<dyn EntityBase>> + use<'a, F> {
        let slots = self.with_index(registry, |index| index.intersecting_slots(&area, matches));
        slots.into_iter().map(move |slot| registry[slot].clone())
    }

    fn with_positions<T>(
        &self,
        registry: &Arc<PlayerRegistry>,
        query: impl FnOnce(Option<&PlayerPositions>) -> T,
    ) -> T {
        if registry.len() < MIN_PLAYERS_TO_SORT {
            return query(None);
        }
        self.with_players(registry, |index| query(index.positions.as_ref()))
    }

    pub(in crate::world) fn nearby_players(
        &self,
        registry: &Arc<PlayerRegistry>,
        pos: Vector3<f64>,
        radius: f64,
    ) -> Vec<Arc<Player>> {
        if registry.len() < MIN_PLAYERS_TO_SORT {
            return registry
                .iter()
                .filter(|player| {
                    player.get_entity().pos.load().squared_distance_to_vec(&pos) <= radius * radius
                })
                .cloned()
                .collect();
        }
        let mut slots: Vec<_> = self.with_players(registry, |index| {
            index
                .positions
                .iter()
                .flat_map(|positions| positions.nearby(pos, radius))
                .map(|(slot, _)| slot)
                .collect()
        });
        // Predicates and equal-distance ties follow the world's player list.
        slots.sort_unstable();
        slots
            .into_iter()
            .map(|slot| registry[slot].clone())
            .collect()
    }

    pub(in crate::world) fn nearby_player_slot(
        &self,
        registry: &Arc<PlayerRegistry>,
        pos: Vector3<f64>,
        radius: f64,
    ) -> Option<usize> {
        self.with_positions(registry, |positions| {
            if let Some(positions) = positions {
                return positions.nearby(pos, radius).next().map(|(slot, _)| slot);
            }
            registry.iter().position(|player| {
                player.get_entity().pos.load().squared_distance_to_vec(&pos) <= radius * radius
            })
        })
    }

    pub(in crate::world) fn has_nearby_alive_player(
        &self,
        registry: &Arc<PlayerRegistry>,
        pos: Vector3<f64>,
        range: f64,
    ) -> bool {
        let alive = |player: &Arc<Player>| !player.is_spectator() && player.get_entity().is_alive();
        if range < 0.0 {
            return registry.iter().any(alive);
        }
        self.with_positions(registry, |positions| {
            if let Some(positions) = positions {
                return positions
                    .nearby(pos, range)
                    .any(|(slot, distance)| distance < range * range && alive(&registry[slot]));
            }
            registry.iter().any(|player| {
                alive(player)
                    && player.get_entity().pos.load().squared_distance_to_vec(&pos) < range * range
            })
        })
    }

    pub(in crate::world) fn nearest_player_distance_sq(
        &self,
        registry: &Arc<PlayerRegistry>,
        pos: Vector3<f64>,
    ) -> Option<f64> {
        self.with_positions(registry, |positions| {
            if let Some(positions) = positions {
                return positions.nearest(pos, |slot| !registry[slot].is_spectator());
            }
            let mut best = f64::MAX;
            for player in registry.iter() {
                if !player.is_spectator() {
                    best = best.min(player.get_entity().pos.load().squared_distance_to_vec(&pos));
                }
            }
            (best < f64::MAX).then_some(best)
        })
    }

    pub fn query_players<'a>(
        &self,
        registry: &'a Arc<PlayerRegistry>,
        area: BoundingBox,
    ) -> impl Iterator<Item = Arc<Player>> + use<'a> {
        let slots = if registry.is_empty() {
            Vec::new()
        } else {
            self.with_players(registry, |index| {
                let mut slots = index.candidates(&area);
                slots.retain(|&slot| index.intersects(slot, &area));
                slots
            })
        };
        slots.into_iter().map(move |slot| registry[slot].clone())
    }

    /// Mobs with game event listeners whose body overlaps `area`, in list order.
    pub fn listeners(
        &self,
        registry: Arc<Registry>,
        area: BoundingBox,
    ) -> impl Iterator<Item = Arc<dyn EntityBase>> + use<> {
        let slots: Vec<usize> = self.with_index(&registry, |index| {
            index
                .listeners
                .iter()
                .copied()
                .filter(|&slot| index.intersects(slot, &area))
                .collect()
        });
        slots.into_iter().map(move |slot| registry[slot].clone())
    }

    pub(crate) fn try_for_each_listener_bounds(
        &self,
        registry: &Arc<Registry>,
        mut visit: impl FnMut(i32, BoundingBox) -> Option<()>,
    ) -> Option<()> {
        self.with_index(registry, |index| {
            for &slot in &index.listeners {
                visit(
                    registry[slot].get_entity().entity_id,
                    index.bounds[slot].load(),
                )?;
            }
            Some(())
        })
    }

    pub fn by_id(&self, registry: &Arc<Registry>, id: i32) -> Option<Arc<dyn EntityBase>> {
        let slot = self.with_index(registry, |index| index.slots.get(&id).copied())?;
        Some(registry[slot].clone())
    }

    /// The first entity with `uuid` in registry order, without a scan.
    pub fn by_uuid(&self, registry: &Arc<Registry>, uuid: Uuid) -> Option<Arc<dyn EntityBase>> {
        let slot = self.with_index(registry, |index| index.uuids.get(&uuid).copied())?;
        Some(registry[slot].clone())
    }

    pub fn player_by_id(&self, registry: &Arc<PlayerRegistry>, id: i32) -> Option<Arc<Player>> {
        let slot = self.with_players(registry, |index| index.slots.get(&id).copied())?;
        Some(registry[slot].clone())
    }

    pub fn player_by_uuid(
        &self,
        registry: &Arc<PlayerRegistry>,
        uuid: Uuid,
    ) -> Option<Arc<Player>> {
        let slot = self.with_players(registry, |index| index.uuids.get(&uuid).copied())?;
        Some(registry[slot].clone())
    }

    pub fn set_bounds(&self, entity_id: i32, bounds: &AtomicCell<BoundingBox>, area: BoundingBox) {
        self.regions
            .update_member_bounds(RegionMember::Entity(entity_id), &area);
        let index = self
            .inner
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let next = Index::entity_range(&area);
        match index.slots.get(&entity_id) {
            None => {
                bounds.store(area);
                return;
            }
            Some(&slot) if index.ranges[slot] == next => {
                index.bounds[slot].store(area);
                bounds.store(area);
                return;
            }
            Some(_) => {}
        }
        drop(index);
        let mut index = self
            .inner
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        index.update(entity_id, &area);
        bounds.store(area);
    }

    pub fn set_player_bounds(
        &self,
        entity_id: i32,
        bounds: &AtomicCell<BoundingBox>,
        area: BoundingBox,
    ) {
        self.regions
            .update_member_bounds(RegionMember::Player(entity_id), &area);
        let index = self
            .players
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let next = Index::entity_range(&area);
        match index.slots.get(&entity_id) {
            None => {
                bounds.store(area);
                return;
            }
            Some(&slot) if index.ranges[slot] == next && index.update_position_in_cell(slot) => {
                index.bounds[slot].store(area);
                bounds.store(area);
                return;
            }
            Some(_) => {}
        }
        drop(index);
        let mut index = self
            .players
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        index.update(entity_id, &area);
        bounds.store(area);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::{
        Entity, ai::test_support::world, interaction::InteractionEntity, passive::cow::CowEntity,
    };
    use pumpkin_data::entity::EntityType;

    fn ids(world: &crate::world::World, area: &BoundingBox) -> Vec<i32> {
        world
            .get_entities_at_box(area)
            .iter()
            .map(|entity| entity.get_entity().entity_id)
            .collect()
    }

    #[tokio::test]
    async fn player_distance_queries_follow_moves_across_cell_boundaries()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::ai::test_support;
        use pumpkin_data::dimension::Dimension;
        use pumpkin_util::GameMode;

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let mut players = Vec::new();
        for i in 0..MIN_PLAYERS_TO_SORT {
            let (player, peer) =
                test_support::java_sound_recipient(&server, &world, &format!("P{i}"))?;
            player
                .get_entity()
                .set_pos(Vector3::new(0.0, 64.0, 32.0 + i as f64));
            players.push((player, peer));
        }
        let first = &players[0].0;
        let second = &players[1].0;
        let center = Vector3::new(0.0, 64.0, -4.0);
        assert!(!world.has_nearby_player(center, 1.0));

        // The player's feet cross the cell boundary while its body still spans both cells.
        first.get_entity().set_pos(Vector3::new(0.0, 64.0, -4.125));
        assert_eq!(world.nearest_player_distance_sq(center), Some(0.015625));
        first.get_entity().set_pos(Vector3::new(0.0, 64.0, -3.875));
        second.get_entity().set_pos(Vector3::new(0.0, 64.0, -4.125));
        assert!(world.has_nearby_player(first.position(), 0.0));
        assert!(!world.has_nearby_alive_player(center, 0.125));
        let nearby = world.get_nearby_players(center, 0.125);
        assert_eq!(nearby.len(), 2);
        assert!(Arc::ptr_eq(&nearby[0], first));
        assert!(Arc::ptr_eq(&nearby[1], second));

        second.get_entity().set_pos(Vector3::new(0.0, 64.0, -4.5));
        first.gamemode.store(GameMode::Spectator);
        assert_eq!(world.nearest_player_distance_sq(center), Some(0.25));
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn player_queries_keep_their_snapshot_when_the_last_player_leaves()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::ai::test_support;
        use pumpkin_data::dimension::Dimension;

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let area = BoundingBox::new(Vector3::new(0.0, 63.0, 0.0), Vector3::new(2.0, 66.0, 2.0));
        assert!(world.get_players_at_box(&area).is_empty());

        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Alex")?;
        player.get_entity().set_pos(Vector3::new(1.0, 64.0, 1.0));
        let players = world.players.load();
        let mut matches = world.entity_index.query_players(&players, area);
        assert!(world.remove_player(&player, false).await.is_some());
        assert!(world.get_all_at_box(&area).is_empty());
        assert!(Arc::ptr_eq(&matches.next().unwrap(), &player));
        assert!(matches.next().is_none());
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn queries_follow_moves_resizes_and_registry_replacement()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let body = CowEntity::new(Entity::new(
            world.clone(),
            Vector3::new(-4.7, 64.0, 0.0),
            &EntityType::COW,
        ));
        world.entities.store(Arc::new(vec![body.clone()]));
        let area = BoundingBox::new(
            Vector3::new(-4.2, 64.0, -0.1),
            Vector3::new(-4.1, 65.0, 0.1),
        );
        assert!(ids(&world, &area).is_empty());
        assert!(
            world
                .get_entity_by_uuid(body.get_entity().entity_uuid)
                .is_some()
        );
        // A bound change within the same grid cells still changes exact membership.
        body.get_entity().set_pos(Vector3::new(-4.6, 64.0, 0.0));
        assert_eq!(ids(&world, &area), [body.get_entity().entity_id]);
        body.get_entity().set_pos(Vector3::new(8.0, 64.0, 0.0));
        assert!(ids(&world, &area).is_empty());
        body.get_entity().bounding_box.store(BoundingBox::new(
            Vector3::new(-5.0, 64.0, -13.0),
            Vector3::new(21.0, 65.0, 13.0),
        ));
        assert_eq!(ids(&world, &area), [body.get_entity().entity_id]);
        body.get_entity()
            .set_pose(pumpkin_data::entity::EntityPose::Dying);
        assert!(ids(&world, &area).is_empty());
        let replacement = InteractionEntity::new(Entity::new(
            world.clone(),
            Vector3::new(-4.0, 64.0, 0.0),
            &EntityType::INTERACTION,
        ));
        world.entities.store(Arc::new(vec![replacement.clone()]));
        assert_eq!(ids(&world, &area), [replacement.entity.entity_id]);
        assert!(
            world
                .get_entity_by_id(body.get_entity().entity_id)
                .is_none()
        );
        assert!(
            world
                .get_entity_by_uuid(body.get_entity().entity_uuid)
                .is_none()
        );
        assert!(
            world
                .get_entity_by_uuid(replacement.entity.entity_uuid)
                .is_some()
        );
        world.entities.store(Arc::new(Vec::new()));
        let removed = Arc::downgrade(&replacement);
        assert!(ids(&world, &area).is_empty());
        drop(replacement);
        assert!(removed.upgrade().is_none());
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn queries_keep_order_and_coverage_across_cells_and_oversized_bounds()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let near = InteractionEntity::new(Entity::new(
            world.clone(),
            Vector3::new(-0.1, 64.0, 0.0),
            &EntityType::INTERACTION,
        ));
        let wide = InteractionEntity::new(Entity::new(
            world.clone(),
            Vector3::new(100.0, 64.0, 0.0),
            &EntityType::INTERACTION,
        ));
        wide.set_width(220.0);
        world
            .entities
            .store(Arc::new(vec![wide.clone(), near.clone()]));
        let area = BoundingBox::new(Vector3::new(-1.0, 63.0, -1.0), Vector3::new(1.0, 66.0, 1.0));
        assert_eq!(
            ids(&world, &area),
            [wide.entity.entity_id, near.entity.entity_id]
        );
        let huge = BoundingBox::new(
            Vector3::new(-1e20, -1e20, -1e20),
            Vector3::new(1e20, 1e20, 1e20),
        );
        assert_eq!(
            ids(&world, &huge),
            [wide.entity.entity_id, near.entity.entity_id]
        );
        // Registry order can change independently of bounds, including island spawn ordering.
        world
            .entities
            .store(Arc::new(vec![near.clone(), wide.clone()]));
        assert_eq!(
            ids(&world, &area),
            [near.entity.entity_id, wide.entity.entity_id]
        );
        wide.set_width(1.0);
        assert_eq!(ids(&world, &area), [near.entity.entity_id]);
        let mut found = Vec::new();
        world.extend_entities_in_box_where(&mut found, usize::MAX, area, |_| true);
        assert_eq!(
            found
                .iter()
                .map(|entity| entity.get_entity().entity_id)
                .collect::<Vec<_>>(),
            [near.entity.entity_id]
        );
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn transferred_bounds_update_the_destination_index()
    -> Result<(), Box<dyn std::error::Error>> {
        let source_folder = tempfile::tempdir()?;
        let destination_folder = tempfile::tempdir()?;
        let source = world(&source_folder);
        let destination = world(&destination_folder);
        let body = CowEntity::new(Entity::new(
            source.clone(),
            Vector3::new(1.0, 64.0, 0.0),
            &EntityType::COW,
        ));
        let area = BoundingBox::new(Vector3::new(0.0, 63.0, -1.0), Vector3::new(2.0, 66.0, 1.0));
        source.entities.store(Arc::new(vec![body.clone()]));
        assert_eq!(ids(&source, &area), [body.get_entity().entity_id]);
        source.entities.store(Arc::new(Vec::new()));
        body.get_entity().set_world(destination.clone());
        destination.entities.store(Arc::new(vec![body.clone()]));
        assert_eq!(ids(&destination, &area), [body.get_entity().entity_id]);
        body.get_entity().set_pos(Vector3::new(20.0, 64.0, 0.0));
        assert!(ids(&source, &area).is_empty());
        assert!(ids(&destination, &area).is_empty());
        assert_eq!(
            ids(&destination, &area.expand(20.0, 0.0, 0.0)),
            [body.get_entity().entity_id]
        );
        source.level.shutdown().await;
        destination.level.shutdown().await;
        Ok(())
    }
}
