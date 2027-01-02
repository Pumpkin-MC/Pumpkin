//! This module groups chunks, entities, and players into regions that can tick
//! independently of one another.
//!
//! Two players exploring distant parts of the world rarely affect each other.
//! If a block update near one player takes longer than a tick, the server can
//! keep ticking the area around the other player. Work that affects both areas
//! needs access to both regions before it can run.
//!
//! # How regions are formed
//!
//! The world is divided into cells of 32 by 32 chunks. A cell is occupied as
//! long as it contains a loaded chunk, an entity, or a player. Occupied cells
//! that share an edge or a corner belong to the same region. A chain of such
//! cells can cover any number of chunks.
//!
//! As the two players approach each other, loading a single chunk can fill the
//! gap between their regions. The regions then merge. When the players move
//! apart again, the region can split once the cells connecting them are empty.
//! A farm that keeps chunks loaded between the players can keep them in the
//! same region even after they leave.
//!
//! # Changes to the region map
//!
//! Chunks can load and entities can move while a tick is in progress.
//! [`RegionDirectory`] records these changes as they happen. Between gameplay
//! phases, [`Level::maintain_regions`](crate::level::Level::maintain_regions)
//! applies the changes together. When a merge or split replaces a region,
//! its scheduler stops accepting work and waits for running operations to
//! finish before the replacement regions become available.
//!
//! An entity can reach its destination before the map reflects the move.
//! Until the transfer takes effect, the original region still controls access
//! to the entity. An interaction at the destination may therefore need both
//! the original region and the one containing the destination.

use std::sync::{
    Arc, Mutex, RwLock,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use std::{num::NonZeroUsize, time::Duration};

use pumpkin_scheduler::{
    RegionContext, RegionDomainId, RegionOwner, RegionRoute, RegionScheduler, SchedulerConfig,
    SchedulerError,
};
use pumpkin_util::math::{boundingbox::BoundingBox, vector2::Vector2};
use rustc_hash::{FxHashMap, FxHashSet};

pub(crate) const REGION_CHUNKS: i32 = 32;
static NEXT_REGION: AtomicU64 = AtomicU64::new(1);
type ChunkPos = Vector2<i32>;
type CellPos = Vector2<i32>;

/// The regions responsible for each occupied cell when a tick was planned.
///
/// A chunk can load before the block entities in its cell tick. After a
/// split or merge, its original region still determines which turn includes
/// it. The caller must acquire the current region before applying the turn.
pub struct RegionChunkRoutes {
    owners: FxHashMap<CellPos, RegionRoute>,
    cells: std::sync::OnceLock<FxHashMap<RegionRoute, Vec<CellPos>>>,
}

impl RegionChunkRoutes {
    /// Groups work by region in input order. If a cell has no route, returns
    /// `None` so the caller can check whether the chunk is still loaded.
    pub fn group_by_region<T>(
        &self,
        items: impl IntoIterator<Item = (ChunkPos, T)>,
    ) -> Option<FxHashMap<RegionDomainId, RegionBatch<T>>> {
        let items = items.into_iter();
        let count = items.size_hint().0;
        let regions = self.owners.len().min(count);
        let mut batches = FxHashMap::default();
        batches.reserve(regions);
        let capacity = count.div_ceil(regions.max(1));
        let mut last = None;
        for (chunk, item) in items {
            let cell = cell_at(chunk);
            let route = match last {
                Some((previous, route)) if previous == cell => route,
                _ => {
                    let route = *self.owners.get(&cell)?;
                    last = Some((cell, route));
                    route
                }
            };
            batches
                .entry(route.id)
                .or_insert_with(|| (route, Vec::with_capacity(capacity)))
                .1
                .push(item);
        }
        Some(batches)
    }

    #[must_use]
    pub fn region_at(&self, chunk: ChunkPos) -> Option<RegionRoute> {
        self.owner_of_cell(cell_at(chunk))
    }

    pub(crate) fn owner_of_cell(&self, cell: CellPos) -> Option<RegionRoute> {
        self.owners.get(&cell).copied()
    }

    pub(crate) fn cells_for(&self, route: RegionRoute) -> &[CellPos] {
        self.cells
            .get_or_init(|| {
                let mut cells = FxHashMap::default();
                for (&cell, &owner) in &self.owners {
                    cells.entry(owner).or_insert_with(Vec::new).push(cell);
                }
                cells
            })
            .get(&route)
            .map_or(&[], Vec::as_slice)
    }
}

/// Identifies cells with unfinished work across region splits and merges.
pub enum PendingRegionTurn<'a> {
    Planned(&'a RegionChunkRoutes, FxHashSet<RegionRoute>),
    Late(&'a DeferredRegions),
}

/// Work for one published region, in the order it was collected.
pub type RegionBatch<T> = (RegionRoute, Vec<T>);

pub(crate) fn next_region_route() -> Result<RegionRoute, SchedulerError> {
    let id = NEXT_REGION
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
        .map_err(|_| SchedulerError::RegionIdsExhausted)?;
    Ok(RegionRoute {
        id: RegionDomainId::new(id),
        generation: 1,
    })
}

/// Returns the cell that contains this chunk, including at negative coordinates.
#[must_use]
pub const fn cell_at(chunk: ChunkPos) -> CellPos {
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

/// Identifies a player or another entity in this world's region map.
///
/// Use the same variant and entity ID when registering, moving, and removing
/// a member. The directory tracks its cell separately so the key stays valid
/// when the member moves.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum RegionMember {
    Entity(i32),
    Player(i32),
}

/// A copy of the chunks and members assigned to one region at the time of lookup.
///
/// Use [`RegionDirectory::snapshots`] to inspect the published map. A snapshot
/// does not keep a region alive. Look up the route again before scheduling
/// work if a chunk has unloaded or a member has moved in the meantime.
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
    moving: Transfers,
}

/// Transfers stay indexed by destination until their new regions take over.
/// A body that extends beyond the neighboring cells must be considered by
/// every query, even when the entity's position is outside the search area.
#[derive(Default)]
struct Transfers {
    destinations: FxHashMap<CellPos, FxHashSet<RegionMember>>,
    unbounded: FxHashSet<RegionMember>,
}

impl Transfers {
    fn clear(&mut self) {
        self.destinations.clear();
        self.unbounded.clear();
    }

    fn remove(&mut self, member: RegionMember, cell: CellPos) {
        self.unbounded.remove(&member);
        if let Some(members) = self.destinations.get_mut(&cell) {
            members.remove(&member);
            if members.is_empty() {
                self.destinations.remove(&cell);
            }
        }
    }

    fn check_bounds(&mut self, member: RegionMember, cell: CellPos, bounds: Option<&BoundingBox>) {
        if self
            .destinations
            .get(&cell)
            .is_some_and(|members| members.contains(&member))
            && !bounds.is_some_and(|bounds| Self::near(cell, bounds))
        {
            self.remove(member, cell);
            self.unbounded.insert(member);
        }
    }

    fn near(cell: CellPos, bounds: &BoundingBox) -> bool {
        let within = |x: f64, z: f64| {
            if !x.is_finite() || !z.is_finite() {
                return false;
            }
            let body = cell_at(Vector2::new(
                (x.floor() as i32) >> 4,
                (z.floor() as i32) >> 4,
            ));
            cell.x.abs_diff(body.x) <= 1 && cell.y.abs_diff(body.y) <= 1
        };
        within(bounds.min.x, bounds.min.z) && within(bounds.max.x, bounds.max.z)
    }

    fn in_area(
        &self,
        min: CellPos,
        max: CellPos,
        margin: i32,
        mut visit: impl FnMut(RegionMember),
    ) {
        if self.destinations.is_empty() {
            return;
        }
        let min = Vector2::new(min.x - margin, min.y - margin);
        let max = Vector2::new(max.x + margin, max.y + margin);
        let count = i64::from(max.x - min.x + 1) * i64::from(max.y - min.y + 1);
        if count <= self.destinations.len() as i64 {
            for x in min.x..=max.x {
                for z in min.y..=max.y {
                    if let Some(members) = self.destinations.get(&Vector2::new(x, z)) {
                        members.iter().copied().for_each(&mut visit);
                    }
                }
            }
        } else {
            for (cell, members) in &self.destinations {
                if (min.x..=max.x).contains(&cell.x) && (min.y..=max.y).contains(&cell.y) {
                    members.iter().copied().for_each(&mut visit);
                }
            }
        }
    }
}

const MOVED_MEMBER_WORDS: usize = 64;

impl RegionMember {
    // A shared bit only causes an extra lookup. Clear bits after publication,
    // when no transfer can still need a bounds update.
    const fn slot(self) -> (usize, u64) {
        let (Self::Player(id) | Self::Entity(id)) = self;
        let bits = id as u32;
        (
            ((bits >> 6) as usize) & (MOVED_MEMBER_WORDS - 1),
            1u64 << (bits & 63),
        )
    }
}

/// 4096-bit lock-free filter for members with pending region transfers so
/// unrelated moving entities do not contend on `RegionDirectory::changes`.
struct MovedMembers {
    any: AtomicBool,
    words: [AtomicU64; MOVED_MEMBER_WORDS],
}

impl Default for MovedMembers {
    fn default() -> Self {
        Self {
            any: AtomicBool::new(false),
            words: std::array::from_fn(|_| AtomicU64::new(0)),
        }
    }
}

impl MovedMembers {
    fn mark(&self, member: RegionMember) {
        let (word, bit) = member.slot();
        self.words[word].fetch_or(bit, Ordering::Release);
        self.any.store(true, Ordering::Release);
    }

    fn contains(&self, member: RegionMember, order: Ordering) -> bool {
        let (word, bit) = member.slot();
        self.words[word].load(order) & bit != 0
    }

    fn is_non_empty(&self) -> bool {
        self.any.load(Ordering::Acquire)
    }

    fn clear(&self) {
        if self.any.load(Ordering::Relaxed) {
            for word in &self.words {
                word.store(0, Ordering::Release);
            }
            self.any.store(false, Ordering::Release);
        }
    }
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

/// The server's timing information for one tick.
///
/// Pass the same values to every region in the world. A server catching up
/// after a stall can start several ticks in quick succession. Keeping both
/// start times lets a delayed region resume at the configured tick rate
/// while other regions follow the server's schedule.
#[derive(Clone, Copy)]
pub struct RegionTickTime {
    pub scheduled: std::time::Instant,
    pub now: std::time::Instant,
    pub interval: Duration,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct RegionClock {
    next: Option<std::time::Instant>,
    interval: Duration,
    delayed: bool,
    stalled_at: Option<u64>,
}

impl RegionClock {
    fn advance(&mut self, time: RegionTickTime, busy: bool) -> bool {
        if self.interval != time.interval {
            self.next = None;
            self.interval = time.interval;
        }
        if busy {
            self.delayed = true;
            return false;
        }
        self.stalled_at = None;
        let start = time.scheduled.max(time.now);
        if self.next.is_some_and(|deadline| start < deadline) {
            return false;
        }
        // A server catching up can issue several ticks back to back. A region
        // that just became available should resume at the configured rate.
        let base = if std::mem::take(&mut self.delayed)
            && start.duration_since(time.scheduled) >= time.interval
        {
            start
        } else {
            self.next.unwrap_or(time.scheduled).max(time.scheduled)
        };
        self.next = base.checked_add(time.interval);
        true
    }
}

/// Selects the regions to skip during a tick or while finishing a late tick.
///
/// [`RegionDirectory::begin_tick_except`] returns the exclusions for the new
/// tick. If a callback misses its deadline, [`RegionDirectory::defer_regions`]
/// adds its regions to those exclusions and returns a separate filter for
/// the remaining work. That filter skips everything *except* the late regions.
///
/// In both cases, [`contains_chunk`](Self::contains_chunk) means the chunk
/// should be skipped. It tests cell coordinates so a split cannot cause a
/// scheduled tick queue to advance twice.
#[derive(Default, Clone)]
pub struct DeferredRegions {
    // A continuation runs only the cells that missed a phase.
    only: bool,
    // A late movement packet can finish on either side of player selection.
    // Its original chunk determines which turn owes the player a tick.
    packet_origins: Option<Arc<FxHashMap<i32, Option<ChunkPos>>>>,
    cells: FxHashSet<CellPos>,
    routes: FxHashSet<RegionRoute>,
}

impl DeferredRegions {
    fn include_pending(&mut self, directory: &Directory, turns: &[PendingRegionTurn<'_>]) {
        for turn in turns {
            match turn {
                PendingRegionTurn::Planned(snapshot, unfinished) => {
                    if directory
                        .cached_tick_routes
                        .get()
                        .is_some_and(|current| std::ptr::eq(current.as_ref(), *snapshot))
                    {
                        continue;
                    }
                    for &route in unfinished {
                        self.cells.extend(snapshot.cells_for(route));
                    }
                }
                PendingRegionTurn::Late(selection) => self.cells.extend(&selection.cells),
            }
        }
        self.routes.extend(
            self.cells
                .iter()
                .filter_map(|&cell| directory.route_at(cell)),
        );
    }

    fn continuation(&self) -> Self {
        Self {
            only: true,
            packet_origins: self.packet_origins.clone(),
            ..Self::default()
        }
    }

    /// Cells skipped by the regular tick or assigned to a late turn.
    pub fn cells(&self) -> impl ExactSizeIterator<Item = CellPos> + '_ {
        self.cells.iter().copied()
    }

    fn insert(&mut self, region: &Region) {
        self.routes.insert(region.scheduler.route());
        self.cells.extend(&region.cells);
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        !self.only
            && self.routes.is_empty()
            && self.cells.is_empty()
            && self.packet_origins.is_none()
    }

    #[must_use]
    pub fn contains_chunk(&self, chunk: ChunkPos) -> bool {
        self.contains_cell(cell_at(chunk))
    }

    pub(crate) fn contains_cell(&self, cell: CellPos) -> bool {
        self.only != self.cells.contains(&cell)
    }

    pub(crate) fn only_cells(&self) -> Option<impl ExactSizeIterator<Item = CellPos> + '_> {
        self.only.then(|| self.cells())
    }

    /// A late phase may have no cells left if an earlier phase deferred them all.
    #[must_use]
    pub fn skips_all_chunks(&self) -> bool {
        self.only && self.cells.is_empty()
    }

    /// Use the player's original chunk for this tick, or skip them entirely
    /// if the packet belongs to an earlier tick.
    pub fn defer_player(&mut self, id: i32, origin: Option<ChunkPos>) {
        Arc::make_mut(self.packet_origins.get_or_insert_with(Arc::default)).insert(id, origin);
    }

    /// Keeps a player on the same turn if they move before a delayed region resumes.
    pub fn pin_player(&mut self, id: i32, chunk: ChunkPos) -> Option<ChunkPos> {
        *Arc::make_mut(self.packet_origins.get_or_insert_with(Arc::default))
            .entry(id)
            .or_insert(Some(chunk))
    }

    /// Share the regular tick's player list with a delayed turn.
    pub fn copy_player_selection(&mut self, other: &Self) {
        self.packet_origins.clone_from(&other.packet_origins);
    }

    /// Returns whether this turn should skip the player, even if a packet moved them.
    #[must_use]
    pub fn contains_player(&self, id: i32, chunk: ChunkPos) -> bool {
        let origin = self
            .packet_origins
            .as_ref()
            .and_then(|origins| origins.get(&id));
        match origin {
            Some(None) => true,
            Some(Some(pos)) => self.contains_chunk(*pos),
            None => self.only || self.contains_chunk(chunk),
        }
    }

    #[must_use]
    pub fn contains(&self, route: RegionRoute) -> bool {
        self.only != self.routes.contains(&route)
    }
}

struct Region {
    clock: RegionClock,
    scheduler: Arc<RegionScheduler<()>>,
    cells: FxHashSet<CellPos>,
    ready: bool,
}

#[derive(Default)]
struct Directory {
    cached_tick_routes: std::sync::OnceLock<Arc<RegionChunkRoutes>>,
    cells: FxHashMap<CellPos, Cell>,
    members: FxHashMap<RegionMember, CellPos>,
    regions: FxHashMap<RegionDomainId, Region>,
    shared_clock: Option<RegionClock>,
    clock_owners: Vec<Arc<RegionScheduler<()>>>,
    closing: Option<Arc<[Arc<RegionScheduler<()>>]>>,
}

struct Component {
    cells: FxHashSet<CellPos>,
    previous: FxHashSet<RegionDomainId>,
}

enum TopologyChange {
    Applied(TopologyUpdate),
    Busy(Vec<RegionOwner<()>>),
}

type MaintenanceGuard = futures::lock::OwnedMutexGuard<Option<TopologyUpdate>>;

#[derive(Default)]
struct TopologyUpdate {
    regions: Vec<Region>,
    retiring: FxHashSet<RegionDomainId>,
}

/// Maps positions and registered members to the regions responsible for them.
///
/// Each level has one directory. Use [`region_at`](Self::region_at) for work
/// at a fixed position and [`published_region_for_member`](Self::published_region_for_member)
/// for work on a particular entity or player. For an interaction that can
/// reach beyond a single position, include every region it can affect.
///
/// Looking up a route does not lock the region. A merge or split can retire
/// that route before work starts. If [`scheduler`](Self::scheduler) reports a
/// stale route, resolve the affected positions and members again.
#[derive(Default)]
pub struct RegionDirectory {
    revision: AtomicU64,
    moved_members: MovedMembers,
    // Set and cleared under the changes lock. Keep it set while a merge
    // waits for callbacks, even after maintain has drained the changes.
    needs_maintenance: AtomicBool,
    changes: Mutex<Changes>,
    publisher: futures::lock::Mutex<()>,
    maintenance: Arc<futures::lock::Mutex<Option<TopologyUpdate>>>,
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
            .map(|region| &region.scheduler)
            .chain(directory.closing.iter().flat_map(|owners| owners.iter()))
            .any(|owner| context.contains_route(owner.route()))
    }

    /// Advances the region clocks when no earlier tick is still running.
    ///
    /// Busy regions share a short timeout so a brief operation can finish
    /// without postponing a whole tick. Use [`Self::begin_tick_except`] if
    /// any callbacks from an earlier tick are still outstanding.
    pub async fn begin_tick(&self, time: RegionTickTime) -> DeferredRegions {
        self.begin_tick_except(time, &FxHashSet::default()).await
    }

    /// Excludes late regions from the current tick and returns a filter for resuming them.
    ///
    /// Use the returned filter for the phases these regions still have to
    /// run. Taking both sets from the same update keeps a callback that
    /// finishes just after the deadline from running the next phase twice.
    pub fn defer_regions(
        &self,
        deferred: &mut DeferredRegions,
        routes: &FxHashSet<RegionRoute>,
    ) -> DeferredRegions {
        self.defer_regions_from_snapshot(deferred, routes, None)
    }

    /// Defers the cells that belonged to each region at the start of the tick.
    /// If a merge or split replaced a region, the snapshot identifies which
    /// chunks still have work left in that tick.
    pub fn defer_regions_from_snapshot(
        &self,
        deferred: &mut DeferredRegions,
        routes: &FxHashSet<RegionRoute>,
        snapshot: Option<&RegionChunkRoutes>,
    ) -> DeferredRegions {
        let turns = routes.iter().map(|&route| (route, 0)).collect();
        self.defer_turns_from_snapshot(deferred, &turns, snapshot)
            .remove(&0)
            .unwrap_or_else(|| deferred.continuation())
    }

    /// Assigns unfinished turns using a single region map. Omits turns whose
    /// cells were all deferred by an earlier phase.
    pub fn defer_turns_from_snapshot(
        &self,
        deferred: &mut DeferredRegions,
        turns: &FxHashMap<RegionRoute, usize>,
        snapshot: Option<&RegionChunkRoutes>,
    ) -> FxHashMap<usize, DeferredRegions> {
        let mut remaining = FxHashMap::default();
        if turns.is_empty() {
            return remaining;
        }
        let mut assign = |turn, cell, current| {
            if !deferred.cells.insert(cell) {
                return;
            }
            let selection = remaining
                .entry(turn)
                .or_insert_with(|| deferred.continuation());
            selection.cells.insert(cell);
            if let Some(route) = current {
                selection.routes.insert(route);
                deferred.routes.insert(route);
            }
        };
        let mut directory = self
            .directory
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        directory.split_clock();
        let snapshot = snapshot.filter(|snapshot| {
            directory
                .cached_tick_routes
                .get()
                .is_none_or(|cached| !std::ptr::eq(cached.as_ref(), *snapshot))
        });
        for (&route, &turn) in turns {
            if let Some(region) = directory.regions.get_mut(&route.id)
                && region.scheduler.route() == route
            {
                region.clock.delayed = true;
                if snapshot.is_none() {
                    for &cell in &region.cells {
                        assign(turn, cell, Some(route));
                    }
                }
            }
        }
        // A region can keep its route as it grows. Only the original cells missed a turn.
        if let Some(snapshot) = snapshot {
            for (&route, &turn) in turns {
                for &cell in snapshot.cells_for(route) {
                    assign(turn, cell, directory.route_at(cell));
                }
            }
        }
        remaining
    }

    /// Advances the clocks of regions that are due and returns the regions to skip.
    ///
    /// Include all unfinished turns in `running`. A turn may be waiting for a
    /// worker or another region between callbacks. Its region can be unlocked
    /// during that wait even though the turn still has work to do.
    pub async fn begin_tick_except(
        &self,
        time: RegionTickTime,
        running: &FxHashSet<RegionRoute>,
    ) -> DeferredRegions {
        self.begin_tick_with_turns(time, running, &[]).await
    }

    /// Resolves unfinished turns and advances region clocks under the same
    /// lock so a merge cannot change owners between the two steps.
    pub async fn begin_tick_with_turns(
        &self,
        time: RegionTickTime,
        running: &FxHashSet<RegionRoute>,
        turns: &[PendingRegionTurn<'_>],
    ) -> DeferredRegions {
        let mut deferred = DeferredRegions::default();
        let mut busy = Vec::new();
        {
            let mut directory = self
                .directory
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            deferred.include_pending(&directory, turns);
            // In steady state every region has the same deadline. Check the
            // published owners without taking their locks or rewriting each clock.
            if let Some(mut clock) = directory.shared_clock
                && running.is_empty()
                && deferred.is_empty()
                && directory
                    .clock_owners
                    .iter()
                    .all(|scheduler| !scheduler.owner().has_active_operation())
                && clock.advance(time, false)
            {
                directory.shared_clock = Some(clock);
                return deferred;
            }
            directory.split_clock();
            for (&cell, entry) in &directory.cells {
                if entry.region.is_none() {
                    deferred.cells.insert(cell);
                }
            }
            for region in directory.regions.values_mut() {
                if !region.ready
                    || running.contains(&region.scheduler.route())
                    || deferred.routes.contains(&region.scheduler.route())
                {
                    region.clock.delayed = true;
                    deferred.insert(region);
                } else if region.scheduler.owner().has_active_operation() {
                    let completed = region.scheduler.owner().completed_operations();
                    if region.clock.stalled_at == Some(completed) {
                        deferred.insert(region);
                    } else {
                        busy.push((region.scheduler.clone(), completed));
                    }
                } else if !region.clock.advance(time, false) {
                    deferred.insert(region);
                }
            }
            if deferred.is_empty()
                && busy.is_empty()
                && let Some(first) = directory.regions.values().next()
                && directory
                    .regions
                    .values()
                    .all(|region| region.clock == first.clock)
            {
                directory.shared_clock = Some(first.clock);
                if directory.clock_owners.is_empty() {
                    directory.clock_owners = directory
                        .regions
                        .values()
                        .map(|region| region.scheduler.clone())
                        .collect();
                }
            }
        }
        if !busy.is_empty() {
            let idle = futures::future::join_all(
                busy.iter()
                    .map(|(region, completed)| region.owner().wait_for_progress(*completed)),
            );
            let _ = tokio::time::timeout(time.interval.min(Duration::from_millis(1)), idle).await;
            let mut directory = self
                .directory
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for (scheduler, completed) in busy {
                // Several short jobs can run back to back. Only postpone the tick
                // if the same job held the region for the entire wait.
                let owner = scheduler.owner();
                let stalled = owner.is_busy() && owner.completed_operations() == completed;
                if let Some(region) = directory.regions.get_mut(&scheduler.route().id)
                    && region.scheduler.route() == scheduler.route()
                    && (!region.ready || !region.clock.advance(time, stalled))
                {
                    region.clock.stalled_at = stalled.then_some(completed);
                    deferred.insert(region);
                }
            }
        }
        deferred
    }

    /// Returns the revision of the published region map.
    ///
    /// Rebuild cached groups when this changes. A member can switch regions
    /// without changing either region's boundaries. Changes to an entity's
    /// velocity or passengers do not, by themselves, change the revision.
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }

    #[must_use]
    pub fn has_multiple_regions(&self) -> bool {
        self.directory
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .regions
            .values()
            .filter(|region| region.ready)
            .nth(1)
            .is_some()
    }

    /// Returns the only region in the world if it is ready to tick.
    /// Its boundaries can change while a worker collects scheduled ticks.
    #[must_use]
    pub fn single_region(&self) -> Option<RegionRoute> {
        let directory = self
            .directory
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if directory.regions.len() != 1 {
            return None;
        }
        let region = directory.regions.values().next()?;
        region.ready.then(|| region.scheduler.route())
    }

    /// Groups chunk work in one pass over the published region map.
    ///
    /// Returns `None` if any position has no ready region. The caller can
    /// then publish the missing chunks and route the original lists again.
    /// The iterator runs under a read lock, so it must only yield data.
    pub fn group_by_region<T>(
        &self,
        items: impl IntoIterator<Item = (ChunkPos, T)>,
    ) -> Option<FxHashMap<RegionDomainId, RegionBatch<T>>> {
        self.tick_route_snapshot().group_by_region(items)
    }

    /// Checks the whole batch against one snapshot of the region's boundaries.
    /// A region can shrink without changing its route.
    pub fn covers_chunks(
        &self,
        route: RegionRoute,
        chunks: impl IntoIterator<Item = ChunkPos>,
    ) -> bool {
        let directory = self
            .directory
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(region) = directory.regions.get(&route.id) else {
            return false;
        };
        region.ready
            && region.scheduler.route() == route
            && chunks
                .into_iter()
                .all(|chunk| region.cells.contains(&cell_at(chunk)))
    }

    /// True only while this exact owner covers the entire published world.
    #[must_use]
    pub fn is_only_region(&self, route: RegionRoute) -> bool {
        let directory = self
            .directory
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        directory.regions.len() == 1
            && directory
                .regions
                .get(&route.id)
                .is_some_and(|region| region.ready && region.scheduler.route() == route)
    }

    /// Keeps replacement regions out of the next tick until the old turn finishes.
    pub fn include_replacement_regions(
        &self,
        snapshot: &RegionChunkRoutes,
        routes: &mut FxHashSet<RegionRoute>,
    ) {
        let directory = self
            .directory
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if directory
            .cached_tick_routes
            .get()
            .is_some_and(|current| std::ptr::eq(current.as_ref(), snapshot))
        {
            return;
        }
        let replacements: Vec<_> = snapshot
            .owners
            .iter()
            .filter(|(_, route)| routes.contains(*route))
            .filter_map(|(&cell, _)| directory.route_at(cell))
            .collect();
        routes.extend(replacements);
    }

    /// Include the new owners of a late turn's cells after a split or merge.
    pub fn current_routes(&self, selection: &DeferredRegions, routes: &mut FxHashSet<RegionRoute>) {
        let directory = self
            .directory
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        routes.extend(
            selection
                .cells
                .iter()
                .filter_map(|cell| directory.route_at(*cell)),
        );
    }

    /// Adds the current routes of the selected cells after a split or merge.
    ///
    /// Keep the original routes too. A late tick can still hold work scheduled
    /// against the previous map.
    pub fn refresh_routes(&self, selection: &mut DeferredRegions) {
        let directory = self
            .directory
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        selection.routes.extend(
            selection
                .cells
                .iter()
                .filter_map(|cell| directory.route_at(*cell)),
        );
    }

    /// Resolves a published route. Retired handles remain revoked after a merge or split.
    pub fn owner(&self, route: RegionRoute) -> Result<RegionOwner<()>, SchedulerError> {
        Ok(self.scheduler(route)?.owner().clone())
    }

    /// Resolves a position and its scheduler under the same directory read lock.
    #[must_use]
    pub fn scheduler_at(&self, chunk: ChunkPos) -> Option<Arc<RegionScheduler<()>>> {
        let directory = self
            .directory
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let id = directory.cells.get(&cell_at(chunk))?.region?;
        let region = directory.regions.get(&id)?;
        region.ready.then(|| region.scheduler.clone())
    }

    /// A retired route cannot accept requests for its replacement.
    pub fn scheduler(
        &self,
        route: RegionRoute,
    ) -> Result<Arc<RegionScheduler<()>>, SchedulerError> {
        let directory = self
            .directory
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        directory
            .regions
            .get(&route.id)
            .filter(|region| region.ready && region.scheduler.route() == route)
            .map(|region| region.scheduler.clone())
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
            self.needs_maintenance.store(true, Ordering::Release);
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
        let previous = changes.members.insert(member, cell);
        if previous != Some(cell) {
            // A remove and re-add can move a member before the old cell is published.
            if let Some(previous) = previous {
                changes.moving.remove(member, previous);
            }
            changes.moving.unbounded.insert(member);
            self.moved_members.mark(member);
            changes.dirty_members.insert(member);
            self.needs_maintenance.store(true, Ordering::Release);
        }
    }

    /// Updates a registration when only the position is known.
    /// Movement cannot register a removed entity again.
    pub fn move_member(&self, member: RegionMember, position: impl FnOnce() -> ChunkPos) {
        self.move_member_with_bounds(member, || (position(), None));
    }

    /// Reads the position and bounds together under the membership lock.
    /// Callers supplying bounds must serialize this snapshot with bounds
    /// changes and call [`Self::update_member_bounds`] before each change.
    pub fn move_member_with_bounds(
        &self,
        member: RegionMember,
        position: impl FnOnce() -> (ChunkPos, Option<BoundingBox>),
    ) {
        let mut changes = self
            .changes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(previous) = changes.members.get(&member).copied() else {
            return;
        };
        let (chunk, bounds) = position();
        let cell = cell_at(chunk);
        if cell != previous {
            changes.members.insert(member, cell);
            changes.dirty_members.insert(member);
            self.needs_maintenance.store(true, Ordering::Release);
            changes.moving.remove(member, previous);
            if bounds.is_some_and(|bounds| Transfers::near(cell, &bounds)) {
                changes
                    .moving
                    .destinations
                    .entry(cell)
                    .or_default()
                    .insert(member);
            } else {
                changes.moving.unbounded.insert(member);
            }
            self.moved_members.mark(member);
        } else if self.moved_members.contains(member, Ordering::Relaxed) {
            // A second move can change the bounds without leaving the destination cell.
            changes.moving.check_bounds(member, cell, bounds.as_ref());
        }
    }

    /// A pose or size change can extend the body without changing its chunk.
    /// Widen the search before the spatial index publishes the new bounds.
    pub fn update_member_bounds(&self, member: RegionMember, bounds: &BoundingBox) {
        if !self.moved_members.contains(member, Ordering::Acquire) {
            return;
        }
        let mut changes = self
            .changes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(cell) = changes.members.get(&member).copied() {
            changes.moving.check_bounds(member, cell, Some(bounds));
        }
    }

    pub fn remove_member(&self, member: RegionMember) {
        let mut changes = self
            .changes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(cell) = changes.members.remove(&member) {
            changes.moving.remove(member, cell);
            changes.dirty_members.insert(member);
            self.needs_maintenance.store(true, Ordering::Release);
        }
    }

    /// Captures the published cell boundaries without copying the chunks or entities.
    #[must_use]
    pub fn chunk_routes(&self) -> RegionChunkRoutes {
        let directory = self
            .directory
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Self::snapshot(&directory)
    }

    fn snapshot(directory: &Directory) -> RegionChunkRoutes {
        RegionChunkRoutes {
            owners: directory
                .cells
                .keys()
                .filter_map(|&cell| directory.route_at(cell).map(|route| (cell, route)))
                .collect(),
            cells: std::sync::OnceLock::new(),
        }
    }

    /// Returns the cell assignments for this tick. Turns share the snapshot
    /// until a change to the region map replaces it.
    pub fn tick_route_snapshot(&self) -> Arc<RegionChunkRoutes> {
        let directory = self
            .directory
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        directory
            .cached_tick_routes
            .get_or_init(|| Arc::new(Self::snapshot(&directory)))
            .clone()
    }

    /// Returns the region responsible for a packet target, even during a merge.
    /// The handler can then retry the packet once the old region finishes.
    pub fn packet_target_route(&self, chunk: ChunkPos) -> Option<RegionRoute> {
        let directory = self
            .directory
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let cell = cell_at(chunk);
        let id = directory.cells.get(&cell)?.region?;
        directory
            .regions
            .get(&id)
            .map(|region| region.scheduler.route())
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

    /// Looks up the region at the member's most recently recorded position.
    ///
    /// During a transfer this can be the destination, or `None` if that cell
    /// has no published region yet. Use [`Self::published_region_for_member`]
    /// to find the region that currently controls access to the member.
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
    ///
    /// After [`Self::move_member`], this continues to report the source region
    /// until the directory applies the move.
    #[must_use]
    pub fn published_region_for_member(&self, member: RegionMember) -> Option<RegionRoute> {
        let directory = self
            .directory
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        directory.route_at(*directory.members.get(&member)?)
    }

    fn pending_transfers(&self) -> Option<std::sync::MutexGuard<'_, Changes>> {
        self.moved_members.is_non_empty().then(|| {
            self.changes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        })
    }

    /// Checks whether the member's region covers all occupied cells in reach.
    ///
    /// A `false` result means the caller must check the full set of routes.
    /// For example, a large search can stay within one region even though
    /// it extends beyond the member's immediate neighbors.
    #[must_use]
    pub fn covers_member_area(
        &self,
        route: RegionRoute,
        member: RegionMember,
        min: ChunkPos,
        max: ChunkPos,
    ) -> bool {
        let min = cell_at(min);
        let max = cell_at(max);
        let changes = self.pending_transfers();
        if let Some(changes) = changes.as_deref() {
            if !changes.moving.unbounded.is_empty() {
                return false;
            }
            let mut nearby = false;
            changes.moving.in_area(min, max, 1, |_| nearby = true);
            if nearby {
                return false;
            }
        }
        let directory = self
            .directory
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(&origin) = directory.members.get(&member) else {
            return false;
        };
        if changes
            .as_deref()
            .is_some_and(|changes| changes.members.get(&member) != Some(&origin))
        {
            return false;
        }
        // Occupied adjacent cells, including the diagonals, share an owner.
        let adjacent =
            |cell: CellPos| cell.x.abs_diff(origin.x) <= 1 && cell.y.abs_diff(origin.y) <= 1;
        adjacent(min) && adjacent(max) && directory.route_at(origin) == Some(route)
    }

    /// Lists the regions that may be needed for an inclusive rectangle of chunks.
    ///
    /// An entity's bounding box can extend outside the cell it moved into.
    /// Include the source regions of nearby transfers until the new regions
    /// take over. If the bounds are unknown, always include the source.
    /// A retiring source is included so acquiring its owner fails until publication.
    #[must_use]
    pub fn routes_in_area(&self, min: ChunkPos, max: ChunkPos) -> Vec<RegionRoute> {
        let min = cell_at(min);
        let max = cell_at(max);
        let changes = self.pending_transfers();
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
                    if let Some(id) = directory
                        .cells
                        .get(&Vector2::new(x, z))
                        .and_then(|cell| cell.region)
                    {
                        ids.insert(id);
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
        if let Some(changes) = changes.as_deref() {
            let mut include = |member| directory.include_source(changes, member, &mut ids);
            changes.moving.in_area(min, max, 1, &mut include);
            changes.moving.unbounded.iter().copied().for_each(include);
        }
        directory.routes_for_ids(ids)
    }

    /// Collects each owner once, including the previous owners of moving entities.
    /// A missing chunk route means the caller cannot safely narrow the reservation.
    pub fn routes_for_chunks(
        &self,
        chunks: impl IntoIterator<Item = ChunkPos>,
    ) -> Option<Vec<RegionRoute>> {
        let changes = self.pending_transfers();
        let directory = self
            .directory
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut ids = FxHashSet::default();
        let mut previous = None;
        for chunk in chunks {
            let cell = cell_at(chunk);
            if previous == Some(cell) {
                continue;
            }
            previous = Some(cell);
            ids.insert(directory.route_at(cell)?.id);
            if let Some(changes) = changes.as_deref() {
                // Spawning can reach the next cell. A moving body can overlap
                // that cell from one cell farther away.
                changes.moving.in_area(cell, cell, 2, |member| {
                    directory.include_source(changes, member, &mut ids);
                });
            }
        }
        if !ids.is_empty()
            && let Some(changes) = changes.as_deref()
        {
            for &member in &changes.moving.unbounded {
                directory.include_source(changes, member, &mut ids);
            }
        }
        directory.ready_routes(ids)
    }

    /// Returns owners only when every cell in the rectangle has a published owner.
    #[must_use]
    pub fn owners_in_area(&self, min: ChunkPos, max: ChunkPos) -> Option<Vec<RegionRoute>> {
        self.collect_area_owners(min, max, None)
    }

    /// A block edit needs its target and each occupied cell within update range.
    /// Empty neighboring cells cannot receive an update.
    pub fn block_update_owners(
        &self,
        pos: ChunkPos,
        min: ChunkPos,
        max: ChunkPos,
    ) -> Option<Vec<RegionRoute>> {
        self.collect_area_owners(min, max, Some(cell_at(pos)))
    }

    fn collect_area_owners(
        &self,
        min: ChunkPos,
        max: ChunkPos,
        target: Option<CellPos>,
    ) -> Option<Vec<RegionRoute>> {
        let (min, max) = (cell_at(min), cell_at(max));
        let changes = self.pending_transfers();
        let directory = self
            .directory
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let width = i64::from(max.x) - i64::from(min.x) + 1;
        let height = i64::from(max.y) - i64::from(min.y) + 1;
        if width <= 0
            || height <= 0
            || (target.is_none() && width.saturating_mul(height) > directory.cells.len() as i64)
        {
            return None;
        }
        let mut ids = FxHashSet::default();
        if let Some(cell) = target {
            ids.insert(directory.route_at(cell)?.id);
        }
        for x in min.x..=max.x {
            for z in min.y..=max.y {
                let cell = Vector2::new(x, z);
                if target.is_none() || directory.cells.contains_key(&cell) {
                    ids.insert(directory.route_at(cell)?.id);
                }
            }
        }
        if let Some(changes) = changes.as_deref() {
            let mut include = |member| directory.include_source(changes, member, &mut ids);
            changes.moving.in_area(min, max, 1, &mut include);
            changes.moving.unbounded.iter().copied().for_each(include);
        }
        if ids.is_empty() {
            return None;
        }
        directory.ready_routes(ids)
    }

    /// Locks the region map without waiting. Returns `None` if the map is busy
    /// or a merge or split is pending.
    pub fn try_lock_region_map(&self) -> Option<impl Send + use<>> {
        self.maintenance
            .clone()
            .try_lock_owned()
            .filter(|pending| pending.is_none())
    }

    /// Finishes any pending merge or split and keeps the region map stable
    /// while a callback needs access to the whole world.
    ///
    /// Move the guard into the callback so cancelling the caller cannot let
    /// new regions start ticking before the callback finishes.
    pub async fn lock_region_map(&self) -> Result<impl Send + use<>, SchedulerError> {
        if Self::check_can_drain().is_err() {
            return self
                .maintenance
                .clone()
                .try_lock_owned()
                .filter(|pending| pending.is_none())
                .ok_or(SchedulerError::InactiveRegionContext);
        }
        let guard = self.maintenance.clone().lock_owned().await;
        self.finish_topology(guard).await
    }

    /// Looks for a busy owner without reserving the group. Callers still need
    /// to reserve the group because `None` can mean the directory was locked.
    #[must_use]
    pub fn busy_owner(&self) -> Option<RegionOwner<()>> {
        self.directory
            .try_read()
            .ok()?
            .regions
            .values()
            .filter(|region| region.ready)
            .map(|region| region.scheduler.owner())
            .find(|owner| owner.has_active_operation())
            .cloned()
    }

    /// Takes one snapshot for work that needs every published region. The
    /// scheduler orders the owners before acquiring them.
    #[must_use]
    pub fn owners(&self) -> Vec<RegionOwner<()>> {
        self.directory
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .regions
            .values()
            .filter(|region| region.ready)
            .map(|region| region.scheduler.owner().clone())
            .collect()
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
            .map(|region| region.scheduler.route())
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
            .is_some_and(|region| region.ready && region.scheduler.route() == route)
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
                    route: region.scheduler.route(),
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

    /// Returns whether a tick must wait for region maintenance before
    /// using the published map. A closed directory also needs the normal
    /// maintenance path so the caller receives the shutdown error.
    #[must_use]
    pub fn needs_maintenance(&self) -> bool {
        self.needs_maintenance.load(Ordering::Acquire)
    }

    fn finish_maintenance(&self, changes: &mut Changes) {
        if changes.dirty_members.is_empty() {
            changes.moving.clear();
            self.moved_members.clear();
            // Chunks can load while the previous update waits for a region.
            if changes.chunks.is_empty() && !changes.closed {
                self.needs_maintenance.store(false, Ordering::Release);
            }
        }
    }

    /// Checks that waiting for retiring owners cannot block a region held by this caller.
    pub fn check_can_drain() -> Result<(), SchedulerError> {
        RegionContext::check_can_drain()
    }

    // New cells can bypass a busy owner only if they cannot merge with an existing region.
    pub(crate) fn try_publish_new_cells(
        &self,
        chunks: &FxHashSet<ChunkPos>,
        is_loaded: impl Fn(ChunkPos) -> bool,
    ) -> Result<bool, SchedulerError> {
        Self::check_can_drain()?;
        let Some(_map) = self.maintenance.try_lock().filter(|p| p.is_none()) else {
            return Ok(false);
        };
        let mut cells: FxHashSet<_> = chunks.iter().copied().map(cell_at).collect();
        let mut restore = {
            let mut changes = self
                .changes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if changes.closed {
                return Err(SchedulerError::Stopped);
            }
            // A queued load can connect these cells to an existing region.
            let queued: FxHashSet<_> = changes.chunks.iter().copied().map(cell_at).collect();
            let mut visit: Vec<_> = cells.iter().copied().collect();
            while let Some(cell) = visit.pop() {
                for neighbor in neighbors(cell) {
                    if queued.contains(&neighbor) && cells.insert(neighbor) {
                        visit.push(neighbor);
                    }
                }
            }
            let mut selected = chunks.clone();
            selected.extend(
                changes
                    .chunks
                    .extract_if(|pos| cells.contains(&cell_at(*pos))),
            );
            self.needs_maintenance.store(true, Ordering::Release);
            RestoreChanges {
                directory: self,
                chunks: selected.into_iter().collect(),
                members: Vec::new(),
                applied: false,
            }
        };
        let loaded = restore
            .chunks
            .iter()
            .map(|&pos| (pos, is_loaded(pos)))
            .collect();
        // A transfer can start during the cache read while the source still owns the entity.
        let mut changes = self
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
        if changes
            .moving
            .unbounded
            .iter()
            .any(|member| directory.members.contains_key(member))
            || cells.iter().any(|&cell| {
                std::iter::once(cell).chain(neighbors(cell)).any(|pos| {
                    directory.cells.contains_key(&pos)
                        || changes.moving.destinations.contains_key(&pos)
                })
            })
        {
            return Ok(false);
        }
        restore.applied = true;
        match directory.update(loaded, Vec::new()) {
            Ok(plan) => {
                debug_assert!(plan.retiring.is_empty());
                self.install_regions(&mut directory, &mut changes, plan);
                Ok(true)
            }
            Err(err) => {
                drop(directory);
                drop(changes);
                drop(self.close_inner());
                Err(err)
            }
        }
    }

    /// Publishes queued changes after affected owners have finished their current work.
    /// Callers must release all region reservations first, including those in other worlds.
    // ASYNC: Waits for running region operations before changing the region map.
    pub(crate) async fn maintain(
        &self,
        is_loaded: impl Fn(ChunkPos) -> bool,
    ) -> Result<(), SchedulerError> {
        Self::check_can_drain()?;
        // Only one publisher queues for a busy owner. Other callers can still
        // register members in unrelated cells.
        let _publisher = if let Some(guard) = self.publisher.try_lock() {
            guard
        } else {
            if let Some(_map) = self.maintenance.try_lock() {
                self.publish_ready_members()?;
            }
            self.publisher.lock().await
        };
        let mut admission = Vec::new();
        loop {
            let (mut pending, update) = if admission.is_empty() {
                let guard = self.maintenance.clone().lock_owned().await;
                let pending = self.finish_topology(guard).await?;
                (pending, self.try_update(&is_loaded)?)
            } else {
                let attempt = RegionOwner::run_group(admission.clone(), |_| async {
                    // A whole-world callback may hold the map while waiting for these reservations.
                    let Some(guard) = self
                        .maintenance
                        .clone()
                        .try_lock_owned()
                        .filter(|g| g.is_none())
                    else {
                        return Ok(None);
                    };
                    Ok(Some((guard, self.try_update(&is_loaded)?)))
                })
                .await;
                match attempt {
                    Ok(Some(update)) => update,
                    Ok(None) => {
                        admission.clear();
                        continue;
                    }
                    Err(SchedulerError::Stopped)
                        if admission
                            .iter()
                            .any(|owner| !self.is_current(owner.route())) =>
                    {
                        admission.clear();
                        continue;
                    }
                    Err(SchedulerError::RegionDependencyCycle { from, to }) => {
                        // Releasing the group lets the earlier operation finish.
                        let Some(owner) = admission.iter().find(|owner| owner.route().id == to)
                        else {
                            return Err(SchedulerError::RegionDependencyCycle { from, to });
                        };
                        owner.wait_until_idle().await?;
                        admission.clear();
                        continue;
                    }
                    Err(error) => return Err(error),
                }
            };
            match update {
                TopologyChange::Applied(plan) => {
                    if !plan.regions.is_empty() || !plan.retiring.is_empty() {
                        *pending = Some(plan);
                        drop(self.finish_topology(pending).await?);
                    }
                    return Ok(());
                }
                TopologyChange::Busy(mut owners) => {
                    self.publish_ready_members()?;
                    drop(pending);
                    // Wait for one owner first to leave the others free. If another
                    // is busy, reserve the group in order. The queues may never
                    // all be empty at once.
                    if admission.is_empty() && owners.len() > 1 {
                        let first = owners
                            .iter()
                            .position(RegionOwner::is_busy)
                            .unwrap_or_default();
                        owners.swap(0, first);
                        owners.truncate(1);
                    }
                    admission = owners;
                }
            }
        }
    }

    fn try_update(
        &self,
        is_loaded: &impl Fn(ChunkPos) -> bool,
    ) -> Result<TopologyChange, SchedulerError> {
        let (chunks, members) = {
            let mut changes = self
                .changes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if changes.closed {
                return Err(SchedulerError::Stopped);
            }
            if changes.chunks.is_empty() && changes.dirty_members.is_empty() {
                self.finish_maintenance(&mut changes);
                return Ok(TopologyChange::Applied(TopologyUpdate::default()));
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
        // Restore unapplied changes before releasing the map.
        let mut restore = RestoreChanges {
            directory: self,
            chunks: chunks.clone(),
            members: members.iter().map(|(member, _)| *member).collect(),
            applied: false,
        };
        // Load and unload notifications can arrive out of order. The cache has the latest state.
        let chunks: Vec<_> = chunks
            .into_iter()
            .map(|pos| (pos, is_loaded(pos)))
            .collect();
        let update = self.update_directory(chunks, members, &mut restore)?;
        if let TopologyChange::Applied(plan) = &update
            && plan.regions.is_empty()
            && plan.retiring.is_empty()
        {
            let mut changes = self
                .changes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            self.finish_maintenance(&mut changes);
        }
        Ok(update)
    }

    fn update_directory(
        &self,
        chunks: Vec<(ChunkPos, bool)>,
        members: Vec<(RegionMember, Option<CellPos>)>,
        restore: &mut RestoreChanges<'_>,
    ) -> Result<TopologyChange, SchedulerError> {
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
                        .map(|region| region.scheduler.owner().clone())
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
            // Before this point a failed reservation can safely return the
            // changes to the queue. A failed rebuild can leave a partial map.
            restore.applied = true;
            self.revision.fetch_add(1, Ordering::Release);
            directory.update(chunks, members).inspect(|plan| {
                for id in &plan.retiring {
                    if let Some(region) = directory.regions.get_mut(id) {
                        region.ready = false;
                    }
                }
            })
        };
        let result = if owners.is_empty() {
            apply()
        } else {
            match RegionOwner::try_run_group(owners.clone(), |_| apply()) {
                Ok(Some(result)) => result,
                Ok(None) | Err(SchedulerError::RegionDependencyCycle { .. }) => {
                    return Ok(TopologyChange::Busy(owners));
                }
                Err(error) => return Err(error),
            }
        };
        if result.is_err() && restore.applied {
            drop(self.close_inner());
        }
        result.map(TopologyChange::Applied)
    }

    // Release the map while retiring callbacks finish so other regions can admit members.
    async fn finish_topology(
        &self,
        mut pending: MaintenanceGuard,
    ) -> Result<MaintenanceGuard, SchedulerError> {
        loop {
            let Some(owner) = self.publish_regions(&mut pending)? else {
                return Ok(pending);
            };
            self.publish_ready_members()?;
            drop(pending);
            owner.join().await?;
            pending = self.maintenance.clone().lock_owned().await;
        }
    }

    fn publish_ready_members(&self) -> Result<(), SchedulerError> {
        let groups = {
            let changes = self
                .changes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let directory = self
                .directory
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut groups = FxHashMap::default();
            for &member in &changes.dirty_members {
                if !directory.members.contains_key(&member)
                    && let Some(&cell) = changes.members.get(&member)
                    && let Some(route) = directory.route_at(cell)
                {
                    groups
                        .entry(route)
                        .or_insert_with(Vec::new)
                        .push((member, cell));
                }
            }
            groups
        };
        for (route, members) in groups {
            self.owner(route)?
                .try_run(|_| {
                    let mut changes = self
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
                    let mut changed = false;
                    for (member, cell) in members {
                        // Movement and removal can supersede a registration before admission.
                        if changes.members.get(&member) != Some(&cell)
                            || directory.members.contains_key(&member)
                            || directory.route_at(cell) != Some(route)
                            || !changes.dirty_members.remove(&member)
                        {
                            continue;
                        }
                        changes.moving.remove(member, cell);
                        directory.members.insert(member, cell);
                        directory
                            .cells
                            .entry(cell)
                            .or_default()
                            .members
                            .insert(member);
                        changed = true;
                    }
                    if changed {
                        self.revision.fetch_add(1, Ordering::Release);
                    }
                    Ok(())
                })?
                .transpose()?;
        }
        Ok(())
    }

    fn publish_regions(
        &self,
        pending: &mut Option<TopologyUpdate>,
    ) -> Result<Option<RegionOwner<()>>, SchedulerError> {
        use futures::FutureExt;
        let Some(plan) = pending.as_ref() else {
            return Ok(None);
        };
        let owners: Vec<_> = {
            let directory = self
                .directory
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            plan.retiring
                .iter()
                .filter_map(|id| {
                    directory
                        .regions
                        .get(id)
                        .map(|region| region.scheduler.clone())
                })
                .collect()
        };
        // State steps may query the directory. Wait for them without holding its lock.
        for owner in &owners {
            owner.stop();
        }
        for owner in owners {
            if owner.owner().join().now_or_never().transpose()?.is_none() {
                return Ok(Some(owner.owner().clone()));
            }
        }
        let mut changes = self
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
        self.install_regions(&mut directory, &mut changes, plan);
        Ok(None)
    }

    fn install_regions(
        &self,
        directory: &mut Directory,
        changes: &mut Changes,
        plan: TopologyUpdate,
    ) {
        directory.split_clock();
        directory.clock_owners.clear();
        self.revision.fetch_add(1, Ordering::Release);
        directory.cached_tick_routes.take();
        for id in plan.retiring {
            directory.regions.remove(&id);
        }
        for region in plan.regions {
            let id = region.scheduler.route().id;
            for cell in &region.cells {
                if let Some(cell) = directory.cells.get_mut(cell) {
                    cell.region = Some(id);
                }
            }
            directory.regions.insert(id, region);
        }
        self.finish_maintenance(changes);
    }

    /// Stops accepting changes and retires every region in this world.
    ///
    /// This returns without waiting for running operations to finish.
    pub fn close(&self) {
        drop(self.close_inner());
    }

    pub(crate) async fn close_and_wait(&self) -> Result<(), SchedulerError> {
        Self::check_can_drain()?;
        let owners = self.close_inner();
        for owner in owners.iter() {
            owner.owner().join().await?;
        }
        Ok(())
    }

    fn close_inner(&self) -> Arc<[Arc<RegionScheduler<()>>]> {
        let mut changes = self
            .changes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        changes.closed = true;
        self.needs_maintenance.store(true, Ordering::Release);
        changes.chunks.clear();
        changes.members.clear();
        changes.dirty_members.clear();
        changes.moving.clear();
        self.moved_members.clear();
        let owners = {
            let mut directory = self
                .directory
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(owners) = &directory.closing {
                owners.clone()
            } else {
                self.revision.fetch_add(1, Ordering::Release);
                directory.cached_tick_routes.take();
                directory.cells.clear();
                directory.members.clear();
                directory.clock_owners.clear();
                directory.shared_clock = None;
                let owners: Arc<[_]> = std::mem::take(&mut directory.regions)
                    .into_values()
                    .map(|region| region.scheduler)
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
            region.scheduler.stop();
        }
    }
}

impl Directory {
    fn split_clock(&mut self) {
        if let Some(clock) = self.shared_clock.take() {
            for region in self.regions.values_mut() {
                region.clock = clock;
            }
        }
    }

    fn include_source(
        &self,
        changes: &Changes,
        member: RegionMember,
        ids: &mut FxHashSet<RegionDomainId>,
    ) {
        if let Some(cell) = changes.members.get(&member)
            && let Some(previous) = self.members.get(&member)
            && previous != cell
            && let Some(id) = self.cells.get(previous).and_then(|cell| cell.region)
        {
            // The body can overlap an empty neighboring cell even when both
            // endpoints share a route. A retiring source must also block admission.
            ids.insert(id);
        }
    }

    fn ready_routes(&self, ids: FxHashSet<RegionDomainId>) -> Option<Vec<RegionRoute>> {
        let mut routes = Vec::with_capacity(ids.len());
        for id in ids {
            let region = self.regions.get(&id)?;
            if !region.ready {
                return None;
            }
            routes.push(region.scheduler.route());
        }
        routes.sort_unstable_by_key(|route| route.id);
        Some(routes)
    }

    fn routes_for_ids(&self, ids: FxHashSet<RegionDomainId>) -> Vec<RegionRoute> {
        let mut routes: Vec<_> = ids
            .into_iter()
            .filter_map(|id| self.regions.get(&id))
            .map(|region| region.scheduler.route())
            .collect();
        routes.sort_unstable_by_key(|route| route.id);
        routes
    }

    fn route_at(&self, cell: CellPos) -> Option<RegionRoute> {
        let region = self.regions.get(&self.cells.get(&cell)?.region?)?;
        region.ready.then(|| region.scheduler.route())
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
        // Changes within occupied cells preserve the shared clock and routes.
        self.split_clock();
        self.cached_tick_routes.take();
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
        // A region can grow or shrink without changing its route. Reuse
        // the route only when one old region maps to one connected group.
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
                // An active callback may still write a cell that just unloaded.
                // Retire its owner before another region can acquire that cell.
                let old = &self.regions[&id];
                if occurrences[&id] == 1
                    && (!old.scheduler.owner().has_active_operation()
                        || old.cells.is_subset(&component.cells))
                {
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
                clock: RegionClock::default(),
                scheduler: Arc::new(RegionScheduler::new(
                    route,
                    (),
                    SchedulerConfig::new(
                        NonZeroUsize::new(128).unwrap_or(NonZeroUsize::MIN),
                        NonZeroUsize::new(32).unwrap_or(NonZeroUsize::MIN),
                        Duration::from_millis(10),
                    ),
                    NonZeroUsize::new(1024 * 1024).unwrap_or(NonZeroUsize::MIN),
                )),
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
