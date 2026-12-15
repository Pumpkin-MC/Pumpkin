//! Tracks which region contains each loaded chunk, entity, and player.
//!
//! Adjacent occupied cells form one region. Merges and splits become visible between
//! gameplay phases, after the old regions stop accepting work and their running calls finish.
//! Moves are recorded first, then applied to the visible region map. Until then, the source
//! region still protects a moved entity, so work at its destination must also lock the source.

use std::sync::{
    Arc, Mutex, RwLock,
    atomic::{AtomicBool, AtomicU64, Ordering},
};

use pumpkin_scheduler::{RegionContext, RegionDomainId, RegionOwner, RegionRoute, SchedulerError};
use pumpkin_util::math::vector2::Vector2;
use rustc_hash::{FxHashMap, FxHashSet};

pub(crate) const REGION_CHUNKS: i32 = 32;
static NEXT_REGION: AtomicU64 = AtomicU64::new(1);
type ChunkPos = Vector2<i32>;
type CellPos = Vector2<i32>;

pub(crate) fn next_region_route() -> Result<RegionRoute, SchedulerError> {
    let id = NEXT_REGION
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
        .map_err(|_| SchedulerError::RegionIdsExhausted)?;
    Ok(RegionRoute {
        id: RegionDomainId::new(id),
        generation: 1,
    })
}

pub(crate) const fn cell_at(chunk: ChunkPos) -> CellPos {
    Vector2::new(
        chunk.x.div_euclid(REGION_CHUNKS),
        chunk.y.div_euclid(REGION_CHUNKS),
    )
}

fn neighbors(cell: CellPos) -> impl Iterator<Item = CellPos> {
    (-1..=1).flat_map(move |dx| {
        (-1..=1).filter_map(move |dz| {
            if dx == 0 && dz == 0 {
                return None;
            }
            Some(Vector2::new(
                cell.x.checked_add(dx)?,
                cell.y.checked_add(dz)?,
            ))
        })
    })
}

/// A live entity or player registered with a world.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum RegionMember {
    Entity(i32),
    Player(i32),
}

/// Published membership of one gameplay region.
#[derive(Clone, Debug)]
pub struct RegionSnapshot {
    pub route: RegionRoute,
    /// Coordinates of the region's 32 by 32 chunk cells.
    pub cells: Vec<Vector2<i32>>,
    pub loaded_chunks: Vec<ChunkPos>,
    pub entities: Vec<i32>,
    pub players: Vec<i32>,
}

#[derive(Default)]
struct Changes {
    closed: bool,
    chunks: FxHashSet<ChunkPos>,
    members: FxHashMap<RegionMember, CellPos>,
    dirty_members: FxHashSet<RegionMember>,
}

#[derive(Default)]
struct Cell {
    chunks: FxHashSet<ChunkPos>,
    members: FxHashSet<RegionMember>,
    region: Option<RegionDomainId>,
}

impl Cell {
    fn is_empty(&self) -> bool {
        self.chunks.is_empty() && self.members.is_empty()
    }
}

struct Region {
    owner: RegionOwner<()>,
    cells: FxHashSet<CellPos>,
    ready: bool,
}

#[derive(Default)]
struct Directory {
    cells: FxHashMap<CellPos, Cell>,
    members: FxHashMap<RegionMember, CellPos>,
    regions: FxHashMap<RegionDomainId, Region>,
    closing: Option<Arc<[RegionOwner<()>]>>,
}

struct Component {
    cells: FxHashSet<CellPos>,
    previous: FxHashSet<RegionDomainId>,
}

struct TopologyUpdate {
    regions: Vec<Region>,
    retiring: FxHashSet<RegionDomainId>,
}

/// Maps loaded chunks, entities, and players to the region owners controlling their state.
///
/// A region owner lets one operation access its region at a time. Recording a change does
///
/// not wait for that operation; `maintain` applies pending changes between gameplay phases.
/// Callers must still determine every region an interaction can affect. Connected cells
/// share an owner, so a 32 by 32 chunk cell is not a fixed gameplay region.
#[derive(Default)]
pub struct RegionDirectory {
    moved_members: AtomicBool,
    changes: Mutex<Changes>,
    maintenance: futures::lock::Mutex<Option<TopologyUpdate>>,
    directory: RwLock<Directory>,
}

struct RestoreChanges<'a> {
    directory: &'a RegionDirectory,
    chunks: Vec<ChunkPos>,
    members: Vec<RegionMember>,
    applied: bool,
}

impl Drop for RestoreChanges<'_> {
    fn drop(&mut self) {
        if !self.applied {
            let mut changes = self
                .directory
                .changes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !changes.closed {
                changes.chunks.extend(self.chunks.iter().copied());
                changes.dirty_members.extend(self.members.iter().copied());
            }
        }
    }
}

impl RegionDirectory {
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.changes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .closed
    }

    #[must_use]
    pub fn contains_context(&self, context: &RegionContext) -> bool {
        let directory = self
            .directory
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        directory
            .regions
            .values()
            .map(|region| &region.owner)
            .chain(directory.closing.iter().flat_map(|owners| owners.iter()))
            .any(|owner| context.contains_route(owner.route()))
    }

    /// Resolves a published route. Retired handles remain revoked after a merge or split.
    pub fn owner(&self, route: RegionRoute) -> Result<RegionOwner<()>, SchedulerError> {
        let directory = self
            .directory
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        directory
            .regions
            .get(&route.id)
            .filter(|region| region.ready && region.owner.route() == route)
            .map(|region| region.owner.clone())
            .ok_or(SchedulerError::StaleRegion {
                region: route.id,
                generation: route.generation,
            })
    }

    /// Checks ownership before committing a short change to this region.
    pub fn step<R>(
        &self,
        context: &RegionContext,
        operation: impl FnOnce() -> R,
    ) -> Result<R, SchedulerError> {
        self.owner(context.route())?
            .step_in(context, None, |(), _| operation())
    }

    pub(crate) fn chunk_changed(&self, position: ChunkPos) {
        let mut changes = self
            .changes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !changes.closed {
            changes.chunks.insert(position);
        }
    }

    /// Registers a member with its current chunk read under the membership lock.
    ///
    /// The callback must only read the member's position.
    pub fn add_member(&self, member: RegionMember, position: impl FnOnce() -> ChunkPos) {
        let mut changes = self
            .changes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if changes.closed {
            return;
        }
        let cell = cell_at(position());
        if changes.members.insert(member, cell) != Some(cell) {
            changes.dirty_members.insert(member);
        }
    }

    /// Updates an existing registration. Movement cannot register a removed entity again.
    ///
    /// The position callback must only read the member's current chunk.
    pub fn move_member(&self, member: RegionMember, position: impl FnOnce() -> ChunkPos) {
        let mut changes = self
            .changes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if changes.closed {
            return;
        }
        let cell = cell_at(position());
        if let Some(previous) = changes.members.get_mut(&member)
            && *previous != cell
        {
            *previous = cell;
            changes.dirty_members.insert(member);
            self.moved_members.store(true, Ordering::Release);
        }
    }

    pub fn remove_member(&self, member: RegionMember) {
        let mut changes = self
            .changes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if changes.members.remove(&member).is_some() {
            changes.dirty_members.insert(member);
        }
    }

    /// Returns the published owner of the containing cell, including its unloaded positions.
    #[must_use]
    pub fn region_at(&self, chunk: ChunkPos) -> Option<RegionRoute> {
        let directory = self
            .directory
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        directory.route_at(cell_at(chunk))
    }

    /// Looks up all chunks in a batch under one read lock. If a chunk has no
    /// route yet, update the region map and look up the whole batch again.
    pub fn resolve_routes(&self, routes: &mut FxHashMap<ChunkPos, Option<RegionRoute>>) {
        let directory = self
            .directory
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for (chunk, route) in routes {
            *route = directory.route_at(cell_at(*chunk));
        }
    }

    /// Returns the live registration's owner once its cell has a published region.
    #[must_use]
    pub fn region_for_member(&self, member: RegionMember) -> Option<RegionRoute> {
        let cell = *self
            .changes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .members
            .get(&member)?;
        let directory = self
            .directory
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        directory.route_at(cell)
    }

    /// Returns the region currently responsible for the member's state.
    #[must_use]
    pub fn published_region_for_member(&self, member: RegionMember) -> Option<RegionRoute> {
        let directory = self
            .directory
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        directory.route_at(*directory.members.get(&member)?)
    }

    /// Lists owners for work in an inclusive rectangle of chunk coordinates.
    /// Pending ownership moves retain their source owners until publication.
    #[must_use]
    pub fn routes_in_area(&self, min: ChunkPos, max: ChunkPos) -> Vec<RegionRoute> {
        let min = cell_at(min);
        let max = cell_at(max);
        let changes = self.moved_members.load(Ordering::Acquire).then(|| {
            self.changes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        });
        let directory = self
            .directory
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let width = i64::from(max.x) - i64::from(min.x) + 1;
        let height = i64::from(max.y) - i64::from(min.y) + 1;
        let mut ids = FxHashSet::default();
        if width <= 0 || height <= 0 {
            return Vec::new();
        }
        if width.saturating_mul(height) <= directory.cells.len() as i64 {
            for x in min.x..=max.x {
                for z in min.y..=max.y {
                    if let Some(route) = directory.route_at(Vector2::new(x, z)) {
                        ids.insert(route.id);
                    }
                }
            }
        } else {
            for (pos, cell) in &directory.cells {
                if pos.x >= min.x
                    && pos.x <= max.x
                    && pos.y >= min.y
                    && pos.y <= max.y
                    && let Some(id) = cell.region
                {
                    ids.insert(id);
                }
            }
        }
        if let Some(changes) = &changes {
            for (member, cell) in &changes.members {
                if let Some(previous) = directory.members.get(member)
                    && *previous != *cell
                    && let Some(route) = directory.route_at(*previous)
                    && directory.route_at(*cell) != Some(route)
                {
                    // Until handoff, even a body extending outside its new cell belongs to the source.
                    ids.insert(route.id);
                }
            }
        }
        let mut routes: Vec<_> = ids
            .into_iter()
            .filter_map(|id| directory.regions.get(&id))
            .filter(|region| region.ready)
            .map(|region| region.owner.route())
            .collect();
        routes.sort_unstable_by_key(|route| route.id);
        routes
    }

    /// Returns owners only when every cell in the rectangle has a published owner.
    #[must_use]
    pub fn owners_in_area(&self, min: ChunkPos, max: ChunkPos) -> Option<Vec<RegionRoute>> {
        {
            let (min, max) = (cell_at(min), cell_at(max));
            let directory = self
                .directory
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let width = i64::from(max.x) - i64::from(min.x) + 1;
            let height = i64::from(max.y) - i64::from(min.y) + 1;
            if width <= 0
                || height <= 0
                || width.saturating_mul(height) > directory.cells.len() as i64
            {
                return None;
            }
            for x in min.x..=max.x {
                for z in min.y..=max.y {
                    directory.route_at(Vector2::new(x, z))?;
                }
            }
        }
        Some(self.routes_in_area(min, max))
    }

    #[must_use]
    pub fn routes(&self) -> Vec<RegionRoute> {
        let directory = self
            .directory
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut routes: Vec<_> = directory
            .regions
            .values()
            .filter(|region| region.ready)
            .map(|region| region.owner.route())
            .collect();
        routes.sort_unstable_by_key(|route| route.id);
        routes
    }

    #[must_use]
    pub fn is_current(&self, route: RegionRoute) -> bool {
        let directory = self
            .directory
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        directory
            .regions
            .get(&route.id)
            .is_some_and(|region| region.ready && region.owner.route() == route)
    }

    /// Copies published membership. Existing snapshots remain unchanged after a merge or split.
    #[must_use]
    pub fn snapshots(&self) -> Vec<RegionSnapshot> {
        let directory = self
            .directory
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut snapshots: Vec<_> = directory
            .regions
            .values()
            .filter(|region| region.ready)
            .map(|region| {
                let mut snapshot = RegionSnapshot {
                    route: region.owner.route(),
                    cells: region.cells.iter().copied().collect(),
                    loaded_chunks: Vec::new(),
                    entities: Vec::new(),
                    players: Vec::new(),
                };
                for cell in &region.cells {
                    if let Some(cell) = directory.cells.get(cell) {
                        snapshot.loaded_chunks.extend(&cell.chunks);
                        for member in &cell.members {
                            match *member {
                                RegionMember::Entity(id) => snapshot.entities.push(id),
                                RegionMember::Player(id) => snapshot.players.push(id),
                            }
                        }
                    }
                }
                snapshot.cells.sort_unstable_by_key(|pos| (pos.x, pos.y));
                snapshot
                    .loaded_chunks
                    .sort_unstable_by_key(|pos| (pos.x, pos.y));
                snapshot.entities.sort_unstable();
                snapshot.players.sort_unstable();
                snapshot
            })
            .collect();
        snapshots.sort_unstable_by_key(|snapshot| snapshot.route.id);
        snapshots
    }

    /// Publishes queued changes after affected owners have finished their current work.
    /// Callers must release this directory's owners first to avoid waiting on themselves.
    // ASYNC: Waits for running region operations before changing the region map.
    pub(crate) async fn maintain(
        &self,
        is_loaded: impl Fn(ChunkPos) -> bool,
    ) -> Result<(), SchedulerError> {
        if let Some(context) = RegionContext::current()
            && self.contains_context(&context)
        {
            return Err(SchedulerError::RegionBusy {
                region: context.route().id,
            });
        }
        let mut pending = self.maintenance.lock().await;
        self.publish_regions(&mut pending).await?;
        let (chunks, members) = {
            let mut changes = self
                .changes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if changes.closed {
                return Err(SchedulerError::Stopped);
            }
            if changes.chunks.is_empty() && changes.dirty_members.is_empty() {
                self.moved_members.store(false, Ordering::Release);
                return Ok(());
            }
            let chunks: Vec<_> = changes.chunks.drain().collect();
            let Changes {
                members: registered,
                dirty_members,
                ..
            } = &mut *changes;
            let members: Vec<_> = dirty_members
                .drain()
                .map(|member| (member, registered.get(&member).copied()))
                .collect();
            (chunks, members)
        };
        // Restore notifications if cancellation interrupts membership admission.
        let mut restore = RestoreChanges {
            directory: self,
            chunks: chunks.clone(),
            members: members.iter().map(|(member, _)| *member).collect(),
            applied: false,
        };
        // Re-read the cache: concurrent load/unload notifications may arrive out of order.
        let chunks: Vec<_> = chunks
            .into_iter()
            .map(|pos| (pos, is_loaded(pos)))
            .collect();
        let plan = self.update_directory(chunks, members).await;
        restore.applied = true;
        let plan = match plan {
            Ok(plan) => plan,
            Err(error) => {
                drop(self.close_inner());
                return Err(error);
            }
        };
        if plan.regions.is_empty() && plan.retiring.is_empty() {
            let changes = self
                .changes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if changes.dirty_members.is_empty() {
                self.moved_members.store(false, Ordering::Release);
            }
            return Ok(());
        }
        // Keep the plan in the directory when an awaiting caller is cancelled.
        *pending = Some(plan);
        self.publish_regions(&mut pending).await
    }

    async fn update_directory(
        &self,
        chunks: Vec<(ChunkPos, bool)>,
        members: Vec<(RegionMember, Option<CellPos>)>,
    ) -> Result<TopologyUpdate, SchedulerError> {
        let owners = {
            let directory = self
                .directory
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut routes = FxHashSet::default();
            for (member, destination) in &members {
                for cell in [directory.members.get(member).copied(), *destination]
                    .into_iter()
                    .flatten()
                {
                    if let Some(route) = directory.route_at(cell) {
                        routes.insert(route.id);
                    }
                }
            }
            routes
                .into_iter()
                .filter_map(|id| {
                    directory
                        .regions
                        .get(&id)
                        .map(|region| region.owner.clone())
                })
                .collect::<Vec<_>>()
        };
        let apply = || {
            let changes = self
                .changes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if changes.closed {
                return Err(SchedulerError::Stopped);
            }
            let mut directory = self
                .directory
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            directory.update(chunks, members).inspect(|plan| {
                for id in &plan.retiring {
                    if let Some(region) = directory.regions.get_mut(id) {
                        region.ready = false;
                    }
                }
            })
        };
        if owners.is_empty() {
            apply()
        } else {
            RegionOwner::run_group(owners, |context| async move {
                let _invocation = context.retain()?;
                apply()
            })
            .await
        }
    }

    async fn publish_regions(
        &self,
        pending: &mut Option<TopologyUpdate>,
    ) -> Result<(), SchedulerError> {
        let Some(plan) = pending.as_ref() else {
            return Ok(());
        };
        let owners: Vec<_> = {
            let directory = self
                .directory
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            plan.retiring
                .iter()
                .filter_map(|id| directory.regions.get(id).map(|region| region.owner.clone()))
                .collect()
        };
        // State steps may query the directory. Wait for them without holding its lock.
        for owner in &owners {
            owner.stop();
        }
        for owner in owners {
            owner.join().await;
        }
        let changes = self
            .changes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if changes.closed {
            drop(changes);
            *pending = None;
            return Err(SchedulerError::Stopped);
        }
        let mut directory = self
            .directory
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let plan = pending.take().ok_or(SchedulerError::Stopped)?;
        for id in plan.retiring {
            directory.regions.remove(&id);
        }
        for region in plan.regions {
            let id = region.owner.route().id;
            for cell in &region.cells {
                if let Some(cell) = directory.cells.get_mut(cell) {
                    cell.region = Some(id);
                }
            }
            directory.regions.insert(id, region);
        }
        if changes.dirty_members.is_empty() {
            self.moved_members.store(false, Ordering::Release);
        }
        Ok(())
    }

    pub fn close(&self) {
        drop(self.close_inner());
    }

    pub(crate) async fn close_and_wait(&self) {
        let owners = self.close_inner();
        for owner in owners.iter() {
            owner.join().await;
        }
    }

    fn close_inner(&self) -> Arc<[RegionOwner<()>]> {
        let mut changes = self
            .changes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        changes.closed = true;
        changes.chunks.clear();
        changes.members.clear();
        changes.dirty_members.clear();
        let owners = {
            let mut directory = self
                .directory
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(owners) = &directory.closing {
                owners.clone()
            } else {
                directory.cells.clear();
                directory.members.clear();
                let owners: Arc<[_]> = std::mem::take(&mut directory.regions)
                    .into_values()
                    .map(|region| region.owner)
                    .collect();
                directory.closing = Some(owners.clone());
                owners
            }
        };
        drop(changes);
        for owner in owners.iter() {
            owner.stop();
        }
        owners
    }
}

impl Drop for RegionDirectory {
    fn drop(&mut self) {
        for region in self
            .directory
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .regions
            .values()
        {
            region.owner.stop();
        }
    }
}

impl Directory {
    fn route_at(&self, cell: CellPos) -> Option<RegionRoute> {
        let region = self.regions.get(&self.cells.get(&cell)?.region?)?;
        region.ready.then(|| region.owner.route())
    }

    fn remember_region(&self, cell: CellPos, affected: &mut FxHashSet<RegionDomainId>) {
        if let Some(id) = self.cells.get(&cell).and_then(|cell| cell.region) {
            affected.insert(id);
        }
    }

    fn update(
        &mut self,
        chunks: Vec<(ChunkPos, bool)>,
        members: Vec<(RegionMember, Option<CellPos>)>,
    ) -> Result<TopologyUpdate, SchedulerError> {
        let mut touched = FxHashSet::default();
        for (pos, _) in &chunks {
            touched.insert(cell_at(*pos));
        }
        for (member, next) in &members {
            if let Some(previous) = self.members.get(member) {
                touched.insert(*previous);
            }
            if let Some(next) = next {
                touched.insert(*next);
            }
        }
        let existing: FxHashSet<_> = touched
            .iter()
            .copied()
            .filter(|cell| self.cells.contains_key(cell))
            .collect();
        let mut affected = FxHashSet::default();
        for cell in &touched {
            self.remember_region(*cell, &mut affected);
            for neighbor in neighbors(*cell) {
                self.remember_region(neighbor, &mut affected);
            }
        }
        for (pos, loaded) in chunks {
            if loaded {
                self.cells
                    .entry(cell_at(pos))
                    .or_default()
                    .chunks
                    .insert(pos);
            } else if let Some(cell) = self.cells.get_mut(&cell_at(pos)) {
                cell.chunks.remove(&pos);
            }
        }
        for (member, next) in members {
            if let Some(previous) = self.members.remove(&member)
                && let Some(cell) = self.cells.get_mut(&previous)
            {
                cell.members.remove(&member);
            }
            if let Some(next) = next {
                self.members.insert(member, next);
                self.cells.entry(next).or_default().members.insert(member);
            }
        }
        for cell in &touched {
            if self.cells.get(cell).is_some_and(Cell::is_empty) {
                self.cells.remove(cell);
            }
        }
        if touched
            .iter()
            .all(|cell| existing.contains(cell) == self.cells.contains_key(cell))
        {
            return Ok(TopologyUpdate {
                regions: Vec::new(),
                retiring: FxHashSet::default(),
            });
        }
        self.rebuild(touched, affected)
    }

    fn rebuild(
        &mut self,
        touched: FxHashSet<CellPos>,
        mut affected: FxHashSet<RegionDomainId>,
    ) -> Result<TopologyUpdate, SchedulerError> {
        let mut candidates: FxHashSet<_> = affected
            .iter()
            .flat_map(|id| self.regions[id].cells.iter().copied())
            .filter(|cell| self.cells.contains_key(cell))
            .collect();
        candidates.extend(
            touched
                .into_iter()
                .filter(|cell| self.cells.contains_key(cell)),
        );
        let mut components = Vec::new();
        while let Some(start) = candidates.iter().next().copied() {
            candidates.remove(&start);
            let mut pending = vec![start];
            let mut component = Component {
                cells: FxHashSet::default(),
                previous: FxHashSet::default(),
            };
            while let Some(cell) = pending.pop() {
                component.cells.insert(cell);
                if let Some(id) = self.cells[&cell].region {
                    component.previous.insert(id);
                }
                for neighbor in neighbors(cell) {
                    if candidates.remove(&neighbor) {
                        pending.push(neighbor);
                    }
                }
            }
            components.push(component);
        }
        let mut occurrences: FxHashMap<RegionDomainId, usize> = FxHashMap::default();
        for component in &components {
            for id in &component.previous {
                *occurrences.entry(*id).or_default() += 1;
            }
        }
        let mut regions = Vec::new();
        for component in components {
            if component.previous.len() == 1 {
                let id = *component
                    .previous
                    .iter()
                    .next()
                    .ok_or(SchedulerError::Stopped)?;
                if occurrences[&id] == 1 {
                    let region = self.regions.get_mut(&id).ok_or(SchedulerError::Stopped)?;
                    region.cells = component.cells;
                    for cell in &region.cells {
                        self.cells
                            .get_mut(cell)
                            .ok_or(SchedulerError::Stopped)?
                            .region = Some(id);
                    }
                    affected.remove(&id);
                    continue;
                }
            }
            let route = next_region_route()?;
            regions.push(Region {
                owner: RegionOwner::new(route, ()),
                cells: component.cells,
                ready: true,
            });
        }
        Ok(TopologyUpdate {
            regions,
            retiring: affected,
        })
    }
}

#[cfg(test)]
mod tests;
