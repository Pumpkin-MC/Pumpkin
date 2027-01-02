//! This module coordinates gameplay ticks across the regions of a world.
//!
//! A region with a large redstone build may have thousands of scheduled block
//! updates to process while another has only a few entities to tick. If the
//! server waited for every callback before starting the next tick, one busy
//! region could slow down players on the other side of the world.
//!
//! # Scheduling a tick
//!
//! At the start of a tick, the world checks which regions are due to run and
//! which are still working on a previous tick. It does this before reading
//! player input or taking scheduled ticks out of their queues. A region that
//! has to wait will still find that work in its queue when it can run again.
//!
//! A [`Turn`] covers the regions that need to work together during one phase.
//! [`TickWork`] keeps an entity's tick and its tracking updates together,
//! even when a viewer is in another region.
//!
//! The simulation pool can run several small turns in one job. The worker
//! acquires each region separately. If one is busy, the worker can move on
//! to the next turn while the scheduler waits for the busy region.
//!
//! # When a region falls behind
//!
//! A deadline limits how long the server waits for a phase. A callback that
//! is still running at the deadline keeps its place in the tick.
//!
//! Suppose a scheduled block tick runs past the deadline. The block tick has
//! already left its queue and may have changed the world. Starting the batch
//! again could apply the same change twice. Skipping straight to the next
//! tick would leave players, entities, and block entities a tick behind.
//!
//! Instead, [`RegionalTicks`] lets the batch finish and resumes with the
//! remaining phases for those chunks. The rest of the world can start its
//! next tick in the meantime. Work that needs both regions still has to
//! wait until it can acquire them together.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

use futures::StreamExt;
use pumpkin_scheduler::{RegionContext, RegionRoute, SchedulerError};
use pumpkin_util::math::vector2::Vector2;
use pumpkin_world::{
    chunk_system::ChunkPos,
    level::{TickData, TickSnapshot},
    region::{DeferredRegions, PendingRegionTurn, RegionTickTime, cell_at},
};
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};
use tokio::task::JoinHandle;

use super::{ChunkTick, EntitySelection, Server, World};
use crate::{
    entity::{EntityBase, player::Player},
    world::region::{RegionAccessError, group_region_work},
};

type TickResult = Result<(), RegionAccessError>;

// A skipped turn or a closing world must not hide a worker failure.
pub(super) fn turn_result(results: impl IntoIterator<Item = TickResult>) -> TickResult {
    results
        .into_iter()
        .filter_map(Result::err)
        .min_by_key(|error| (error.can_skip_turn(), error.is_owner_unavailable()))
        .map_or(Ok(()), Err)
}
mod chunks;
mod entities;
mod gameplay;
use entities::{EntityTickGroups, TickWork};
use gameplay::{GameplayStep, RegionalGameplay};

/// Signals that the world has finished its environment and lighting updates.
///
/// A late packet callback waits for this signal before ticking chunks.
/// Keep that tick's passive spawn decision and scheduled tick cutoff.
/// If the sender is dropped, the tick was cancelled.
type PacketBarrier = tokio::sync::oneshot::Sender<(bool, Arc<TickSnapshot>)>;

/// The first phase a region still needs to run after a delayed turn finishes.
///
/// By the weather phase, the region has already collected its chunk ticks.
/// Keep the original tick settings so a late region can resume without
/// advancing the scheduled tick queues a second time.
#[derive(Clone, Copy)]
enum NextPhase {
    Chunks,
    Weather {
        random_tick_speed: i64,
        spawn_passives: bool,
    },
    Entities,
}

/// The regions covered by a turn.
///
/// A late turn also keeps the affected cells. If a region splits while the
/// turn waits, the world can find the new regions containing those cells.
enum TurnRoutes {
    Local(RegionRoute),
    Shared(Vec<RegionRoute>),
    Late(Vec<RegionRoute>, Box<DeferredRegions>),
}

impl From<Vec<RegionRoute>> for TurnRoutes {
    fn from(routes: Vec<RegionRoute>) -> Self {
        Self::Shared(routes)
    }
}

impl std::ops::Deref for TurnRoutes {
    type Target = [RegionRoute];

    fn deref(&self) -> &Self::Target {
        match self {
            Self::Local(route) => std::slice::from_ref(route),
            Self::Shared(routes) | Self::Late(routes, _) => routes,
        }
    }
}

/// Tracks completion of one group of related callbacks in a tick phase.
///
/// A turn can be waiting for a worker or for access to another region. In
/// either case its regions still have work in progress, even when none of
/// their locks are held. Mark the turn complete only after the last callback
/// or retry has finished.
struct Turn {
    routes: TurnRoutes,
    done: AtomicBool,
    // Only a missed deadline needs a waiter for an individual turn.
    waiter: std::sync::OnceLock<Box<tokio::sync::Notify>>,
}

impl Turn {
    fn complete(&self) {
        self.done.store(true, Ordering::Release);
        if let Some(waiter) = self.waiter.get() {
            waiter.notify_one();
        }
    }
}

const MAX_JOB_WEIGHT: usize = 256;

// Equal-sized turns can be split directly into slices. Keep a second job
// per worker so that idle workers can take turns from a busier one.
fn uniform_job_size<T>(
    items: &[(usize, T)],
    workers: usize,
    weight: impl Fn(&T) -> usize,
) -> Option<usize> {
    let size = weight(&items.first()?.1).max(1);
    if !items[1..]
        .iter()
        .all(|(_, item)| weight(item).max(1) == size)
    {
        return None;
    }
    Some(
        items
            .len()
            .div_ceil(2 * workers)
            .min((MAX_JOB_WEIGHT / size).max(1)),
    )
}

// When turns vary in size, keep large regions in jobs of their own.
fn local_jobs<T>(
    mut items: &mut [(usize, T)],
    workers: usize,
    weight: impl Fn(&T) -> usize,
) -> Vec<&mut [(usize, T)]> {
    let total: usize = items.iter().map(|(_, item)| weight(item).max(1)).sum();
    let target = total.div_ceil(2 * workers).clamp(1, MAX_JOB_WEIGHT);
    let mut jobs = Vec::with_capacity(2 * workers);
    let mut size = 0;
    let mut count = 0;
    while !items.is_empty() {
        let next = weight(&items[count].1).max(1);
        if count == 0 || size + next <= target {
            size += next;
            count += 1;
            if size < target && count < items.len() {
                continue;
            }
        }
        let (job, rest) = items.split_at_mut(count);
        jobs.push(job);
        items = rest;
        count = 0;
        size = 0;
    }
    jobs
}

// A retired route is safe to retry before admission. Once a callback starts,
// only it can tell which work remains.
fn try_local_turn(
    world: &World,
    route: RegionRoute,
    work: impl FnOnce(
        &RegionContext,
        &pumpkin_scheduler::RegionOwner<()>,
    ) -> Result<bool, SchedulerError>,
) -> Result<bool, SchedulerError> {
    let regions = world.regions();
    let result = regions.scheduler(route).and_then(|scheduler| {
        let owner = scheduler.owner();
        owner.try_run(|context| work(context, owner))
    });
    match result {
        Ok(Some(done)) => done,
        Ok(None) => Ok(false),
        Err(SchedulerError::StaleRegion { .. } | SchedulerError::Stopped)
            if !regions.is_closed() && !regions.is_current(route) =>
        {
            Ok(false)
        }
        Err(error) => Err(error),
    }
}

// ASYNC: Start retries as soon as a worker finds a busy region or a new
// dependency. A slow callback elsewhere must not delay those retries.
async fn run_local<T, Fut>(
    world: &Arc<World>,
    turns: &Arc<[Turn]>,
    mut items: Vec<(usize, T)>,
    weight: impl Fn(&T) -> usize + Send + 'static,
    run: impl Fn(&Arc<World>, &mut T, RegionRoute) -> Result<bool, SchedulerError>
    + Sync
    + Send
    + 'static,
    retry: impl Fn(usize, T) -> Fut,
) -> TickResult
where
    T: Default + Send + 'static,
    Fut: Future<Output = TickResult>,
{
    if items.is_empty() {
        return Ok(());
    }
    let marks = turns.clone();
    let (send, receive) = futures::channel::mpsc::unbounded();
    let local = world.run_simulation(move |world| {
        let apply = |(index, item): &mut (usize, T)| {
            let turn = &marks[*index];
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                RegionContext::with_optional(None, || run(&world, item, turn.routes[0]))
            }))
            .unwrap_or_else(|_| Err(SchedulerError::Backend("Region tick panicked".into())));
            let job = match result {
                Ok(true) => return turn.complete(),
                Ok(false) => Ok((*index, std::mem::take(item))),
                Err(err) => Err(err),
            };
            let _ = send.unbounded_send(job);
        };
        let workers = rayon::current_num_threads();
        if workers == 1 || items.len() == 1 {
            items.iter_mut().for_each(apply);
        } else if items.len() <= 2 * workers {
            items.par_iter_mut().with_max_len(1).for_each(apply);
        } else if let Some(size) = uniform_job_size(&items, workers, &weight) {
            items.par_chunks_mut(size).with_max_len(1).for_each(|job| {
                job.iter_mut().for_each(&apply);
            });
        } else {
            local_jobs(&mut items, workers, weight)
                .into_par_iter()
                .with_max_len(1)
                .for_each(|job| job.iter_mut().for_each(&apply));
        }
    });
    let retries = receive
        .map(|job| {
            let retry = &retry;
            async move {
                let (index, item) = job?;
                retry(index, item).await?;
                turns[index].complete();
                Ok::<_, RegionAccessError>(())
            }
        })
        .buffer_unordered(usize::MAX)
        .collect::<Vec<_>>();
    let (local, results) = futures::join!(local, retries);
    turn_result(std::iter::once(local.map_err(Into::into)).chain(results))
}

struct PlayerGroup {
    players: Vec<Arc<Player>>,
    idle_viewers: Vec<Arc<Player>>,
}

/// Identifies the turn responsible for a player until it finishes.
struct PlayerOrigin {
    turn: usize,
    player: i32,
    chunk: pumpkin_world::chunk_system::ChunkPos,
}

#[derive(Default)]
struct CellTurns(FxHashMap<Vector2<i32>, usize>);

impl CellTurns {
    fn find(&self, turns: &[Turn], chunk: ChunkPos) -> Option<usize> {
        if let [turn] = turns
            && let TurnRoutes::Late(_, selection) = &turn.routes
        {
            return (!selection.contains_chunk(chunk)).then_some(0);
        }
        self.0.get(&cell_at(chunk)).copied()
    }
}

struct LateTurns {
    indices: Vec<usize>,
    turns: Vec<Turn>,
    cells: CellTurns,
}

/// Keeps the turns submitted together and the task driving them.
///
/// Check the individual turns to see which regions can advance. Join the
/// task to collect errors or to wait for the whole group during shutdown.
struct TickFrame {
    route_snapshot: Option<Arc<pumpkin_world::region::RegionChunkRoutes>>,
    player_origins: Vec<PlayerOrigin>,
    pending_entities: Vec<(usize, i32)>,
    late_selection: Option<(Arc<EntitySelection>, CellTurns)>,
    turns: Arc<[Turn]>,
    task: JoinHandle<TickResult>,
    waited_next_tick: bool,
}

impl TickFrame {
    fn unfinished_routes(turns: &[Turn]) -> FxHashMap<RegionRoute, usize> {
        turns
            .iter()
            .enumerate()
            .filter(|(_, turn)| !turn.done.load(Ordering::Acquire))
            .flat_map(|(index, turn)| turn.routes.iter().map(move |&route| (route, index)))
            .collect()
    }

    // Until a turn finishes, a moved entity still belongs to that turn.
    fn keep_pending_entities(&mut self, work: &TickWork) {
        let owners = Self::unfinished_routes(&self.turns);
        // Markers have no tracker, so the tracking list alone would miss them.
        for group in &work.regions.groups {
            if let Some(&turn) = owners.get(&group.scheduler.route()) {
                self.pending_entities.extend(
                    group
                        .indices
                        .iter()
                        .map(|&index| (turn, work.entities.entity(index).get_entity().entity_id)),
                );
            }
        }
        for group in &work.tracking.regions {
            let Some(&turn) = owners.get(&group.scheduler.route()) else {
                continue;
            };
            for tracked in &group.entities {
                let base = tracked.entity.get_entity();
                if let Some(player) = tracked.entity.get_player() {
                    self.player_origins.push(PlayerOrigin {
                        turn,
                        player: player.entity_id(),
                        chunk: base.chunk_pos.load(),
                    });
                } else {
                    self.pending_entities.push((turn, base.entity_id));
                }
            }
        }
    }

    /// Pairs each deferred turn with the index of the callback it must wait for.
    fn defer_unfinished_turns(
        &mut self,
        world: &World,
        deferred: &mut DeferredRegions,
    ) -> LateTurns {
        let owners = Self::unfinished_routes(&self.turns);
        let mut selections = world.regions().defer_turns_from_snapshot(
            deferred,
            &owners,
            self.route_snapshot.as_deref(),
        );
        let count = selections.len();
        let mut late = LateTurns {
            indices: Vec::with_capacity(count),
            turns: Vec::with_capacity(count),
            cells: CellTurns::default(),
        };
        for (i, turn) in self.turns.iter().enumerate() {
            let Some(selection) = selections.remove(&i) else {
                continue;
            };
            turn.waiter.get_or_init(Default::default);
            if count > 1 {
                let index = late.turns.len();
                late.cells
                    .0
                    .extend(selection.cells().map(|cell| (cell, index)));
            }
            late.indices.push(i);
            late.turns.push(Turn {
                routes: TurnRoutes::Late(turn.routes.to_vec(), Box::new(selection)),
                done: AtomicBool::new(false),
                waiter: std::sync::OnceLock::new(),
            });
        }
        // Use the same completion decision for both halves of the handoff.
        // A second read of turn.done could disagree with the one above.
        self.player_origins.retain_mut(|origin| {
            let Ok(index) = late.indices.binary_search(&origin.turn) else {
                return false;
            };
            origin.turn = index;
            deferred.defer_player(origin.player, Some(origin.chunk));
            true
        });
        if !late.turns.is_empty() {
            // A spectator can follow a camera into a late region without sending a packet.
            // Pin every player before either side selects its next batch.
            let assigned: FxHashSet<_> = self
                .player_origins
                .iter()
                .map(|origin| origin.player)
                .collect();
            for player in world.players.load().iter() {
                let id = player.entity_id();
                if assigned.contains(&id) {
                    continue;
                }
                let Some(chunk) = deferred.pin_player(id, player.get_entity().chunk_pos.load())
                else {
                    continue;
                };
                if let Some(turn) = late.cells.find(&late.turns, chunk) {
                    self.player_origins.push(PlayerOrigin {
                        turn,
                        player: id,
                        chunk,
                    });
                }
            }
            for turn in &mut late.turns {
                if let TurnRoutes::Late(_, selection) = &mut turn.routes {
                    selection.copy_player_selection(deferred);
                }
            }
        }
        late
    }
}

/// Keeps unfinished turns and their errors across ticks.
///
/// Call [`Self::reap`] before [`Self::pending_turns`] to exclude busy regions
/// from the next tick. Manual ticks and freezes wait for all turns.
#[derive(Default)]
pub(in crate::world) struct RegionalTicks {
    pub(in crate::world) closed: bool,
    frames: Vec<TickFrame>,
    selection: Option<Arc<EntitySelection>>,
    failure: Option<RegionAccessError>,
    gameplay: RegionalGameplay,
    transfers: crate::world::shared_gameplay::SharedTurn,
}

#[derive(Default)]
struct PendingTurns<'a> {
    origins: Vec<PendingRegionTurn<'a>>,
    routes: FxHashSet<RegionRoute>,
    players: Vec<i32>,
    entities: FxHashSet<i32>,
}

impl PendingTurns<'_> {
    fn defer_players(&self, deferred: &mut DeferredRegions) {
        for &player in &self.players {
            deferred.defer_player(player, None);
        }
    }
}

impl RegionalTicks {
    pub(super) fn record_result(&mut self, result: TickResult) {
        if let Err(error) = result {
            self.failure = turn_result([self.failure.take().map_or(Ok(()), Err), Err(error)]).err();
        }
    }

    pub(super) fn is_idle(&self) -> bool {
        self.frames.is_empty()
            && self.failure.is_none()
            && self.gameplay.is_idle()
            && self.transfers.idle()
    }

    // Use the same completion snapshot for routes, players and entities.
    fn pending_turns(&mut self, world: &World) -> PendingTurns<'_> {
        let mut pending = PendingTurns::default();
        for frame in &mut self.frames {
            let mut routes = FxHashSet::default();
            let unfinished: Vec<_> = frame
                .turns
                .iter()
                .map(|turn| {
                    if turn.done.load(Ordering::Acquire) {
                        return false;
                    }
                    routes.extend(turn.routes.iter().copied());
                    if let TurnRoutes::Late(_, selection) = &turn.routes {
                        pending.origins.push(PendingRegionTurn::Late(selection));
                    }
                    true
                })
                .collect();
            pending.routes.extend(&routes);
            if !routes.is_empty()
                && let Some(snapshot) = &frame.route_snapshot
            {
                pending
                    .origins
                    .push(PendingRegionTurn::Planned(snapshot, routes));
            }
            for origin in &frame.player_origins {
                if unfinished[origin.turn] {
                    pending.players.push(origin.player);
                }
            }
            // Each arrival belongs to one late turn, even if the frame spans several ticks.
            if let Some((selection, cells)) = frame.late_selection.take() {
                for (id, chunk) in selection.arrivals(world) {
                    if let Some(turn) = cells.find(&frame.turns, chunk)
                        && unfinished[turn]
                    {
                        frame.pending_entities.push((turn, id));
                    }
                }
            }
            for &(turn, id) in &frame.pending_entities {
                if unfinished[turn] {
                    pending.entities.insert(id);
                }
            }
        }
        pending
    }

    /// Collects finished turns. Without a deadline, it waits for all turns
    /// and drains shared gameplay.
    pub(in crate::world) async fn reap(&mut self, deadline: Option<Instant>) -> TickResult {
        let mut i = 0;
        while i < self.frames.len() {
            if deadline.is_none() || self.frames[i].task.is_finished() {
                let result = (&mut self.frames[i].task)
                    .await
                    .unwrap_or_else(|err| Err(SchedulerError::Backend(err.to_string()).into()));
                self.frames.swap_remove(i);
                // Record errors before the next await can be canceled.
                self.record_result(result);
            } else {
                i += 1;
            }
        }
        let transfers = self.transfers.collect().await.map(|_| ());
        self.record_result(transfers);
        let result = self.gameplay.reap(deadline).await;
        turn_result([self.failure.take().map_or(Ok(()), Err), result])
    }

    pub(super) async fn tick_raids(&mut self, world: &Arc<World>) -> TickResult {
        self.gameplay.world = Arc::downgrade(world);
        self.gameplay.pending().raids += 1;
        self.gameplay.replay(world, GameplayStep::Raid).await
    }

    // ASYNC: Let each player group release its regions as soon as it finishes.
    async fn player_phase(
        &mut self,
        world: &Arc<World>,
        server: &Arc<Server>,
        players: &[Arc<Player>],
        deferred: &mut DeferredRegions,
        time: RegionTickTime,
        phase: NextPhase,
    ) -> Result<Option<PacketBarrier>, RegionAccessError> {
        let packets = matches!(phase, NextPhase::Chunks);
        let mut snapshot = world.regions().tick_route_snapshot();
        let proposed = world.player_groups(players, packets);
        let groups = if Arc::ptr_eq(&snapshot, &world.regions().tick_route_snapshot()) {
            proposed
        } else {
            let _map = world.regions().lock_region_map().await?;
            snapshot = world.regions().tick_route_snapshot();
            world.player_groups(players, packets)
        };
        let origins = groups
            .iter()
            .enumerate()
            .flat_map(|(index, (_, group))| {
                group.players.iter().map(move |player| PlayerOrigin {
                    turn: index,
                    player: player.entity_id(),
                    chunk: player.get_entity().chunk_pos.load(),
                })
            })
            .collect::<Vec<_>>();
        let (routes, jobs): (Vec<_>, Vec<_>) = groups.into_iter().unzip();
        let worker = world.clone();
        let server = server.clone();
        let next = self.frames.len();
        // Leave time for entity and block entity ticks.
        let terrain_deadline = Some(time.now + time.interval / 4);
        self.submit(
            Some(snapshot),
            routes.into_iter(),
            time.now + time.interval,
            move |turns| async move {
                let mut local = Vec::new();
                let mut shared = Vec::new();
                for (index, group) in jobs.into_iter().enumerate() {
                    let PlayerGroup {
                        players,
                        idle_viewers,
                    } = group;
                    if matches!(phase, NextPhase::Entities)
                        && players.len() == 1
                        && turns[index].routes.len() == 1
                    {
                        local.push((
                            index,
                            LocalPlayerTick {
                                terrain_deadline,
                                players,
                                ..LocalPlayerTick::default()
                            },
                        ));
                    } else {
                        shared.push((index, players, idle_viewers));
                    }
                }
                let ticking = server.clone();
                let local_ticks = run_local(
                    &worker,
                    &turns,
                    local,
                    |_| 1,
                    move |world, job, route| job.try_run(world, &ticking, route),
                    |_, job| job.finish(&worker, &server),
                );
                let shared_ticks = futures::future::join_all(shared.into_iter().map(
                    |(index, players, idle_viewers)| {
                        let turn = &turns[index];
                        let world = &worker;
                        let server = &server;
                        async move {
                            if matches!(phase, NextPhase::Chunks) {
                                world
                                    .process_packet_batch(server, players, idle_viewers)
                                    .await?;
                            } else {
                                world
                                    .tick_players(server, &players, true, terrain_deadline)
                                    .await?;
                            }
                            turn.complete();
                            Ok::<_, RegionAccessError>(())
                        }
                    },
                ));
                let (result, shared) = futures::join!(local_ticks, shared_ticks);
                turn_result(std::iter::once(result).chain(shared))
            },
        )
        .await?;
        if let Some(frame) = self.frames.get_mut(next) {
            frame.player_origins = origins;
        }
        Ok(self.resume_late(next, world, deferred, phase))
    }

    /// Arranges for unfinished turns to resume at `phase`.
    ///
    /// A callback can finish while the server handles the timeout. Use the
    /// same set of turns to exclude regions from this tick and to schedule
    /// the remaining phases. Otherwise a region could run a phase twice or
    /// miss it altogether.
    ///
    /// For delayed packets, the caller signals the returned [`PacketBarrier`]
    /// once the world is ready to tick chunks.
    fn resume_late(
        &mut self,
        index: usize,
        world: &Arc<World>,
        deferred: &mut DeferredRegions,
        phase: NextPhase,
    ) -> Option<PacketBarrier> {
        let frame = self.frames.get_mut(index)?;
        let LateTurns {
            indices,
            turns: remaining,
            cells,
        } = frame.defer_unfinished_turns(world, deferred);
        if remaining.is_empty() {
            return None;
        }
        // Packet handling comes before the world's environment and lighting updates.
        // A late packet must still wait for those updates before ticking chunks.
        let (barrier, wait) = if matches!(phase, NextPhase::Chunks) {
            let (send, receive) = tokio::sync::oneshot::channel();
            (Some(send), Some(receive))
        } else {
            (None, None)
        };
        let server = world.server.upgrade()?;
        let world = world.clone();
        self.gameplay.world = Arc::downgrade(&world);
        let strikes = self.gameplay.lightning.clone();
        let prior = self.frames.swap_remove(index);
        let selection = self
            .selection
            .get_or_insert_with(|| Arc::new(EntitySelection::capture(&world, FxHashSet::default())))
            .clone();
        if !matches!(phase, NextPhase::Chunks) {
            selection.pin_area(&world);
        }
        let pending_entities = selection
            .origins()
            .filter_map(|(id, chunk)| cells.find(&remaining, chunk).map(|turn| (turn, id)))
            .collect();
        let late_selection = Some((selection.clone(), cells));
        let turns: Arc<[Turn]> = remaining.into();
        let pending = turns.clone();
        let task = tokio::spawn(async move {
            let originals = prior.turns;
            let drive = Self::wait_for_turns(prior.task, &originals);
            let resume = async {
                let packet_tick = if let Some(wait) = wait {
                    let Ok(tick) = wait.await else {
                        return Ok(());
                    };
                    Some(tick)
                } else {
                    None
                };
                let results = futures::future::join_all(
                    indices.into_iter().zip(pending.iter()).map(|(i, turn)| {
                        let original = &originals[i];
                        let strikes = &strikes;
                        let packet_tick = packet_tick.clone();
                        let roster = &selection;
                        let world = &world;
                        let server = &server;
                        async move {
                            if !original.done.load(Ordering::Acquire) {
                                original
                                    .waiter
                                    .get_or_init(Default::default)
                                    .notified()
                                    .await;
                            }
                            if original.done.load(Ordering::Acquire)
                                && let TurnRoutes::Late(_, selection) = &turn.routes
                            {
                                world
                                    .finish_late_tick(
                                        server,
                                        roster.chunks(world, selection),
                                        phase,
                                        packet_tick,
                                        strikes,
                                    )
                                    .await?;
                            }
                            turn.complete();
                            Ok::<_, RegionAccessError>(())
                        }
                    }),
                )
                .await;
                turn_result(results)
            };
            let results: [TickResult; 2] = futures::join!(drive, resume).into();
            turn_result(results)
        });
        self.frames.push(TickFrame {
            route_snapshot: None,
            player_origins: prior.player_origins,
            pending_entities,
            late_selection,
            turns,
            task,
            waited_next_tick: false,
        });
        barrier
    }

    async fn wait_for_turns(task: JoinHandle<TickResult>, turns: &[Turn]) -> TickResult {
        let result = task.await;
        // A failed task can exit without marking every turn complete.
        for turn in turns {
            if let Some(waiter) = turn.waiter.get() {
                waiter.notify_one();
            }
        }
        result.map_err(|err| SchedulerError::Backend(err.to_string()))?
    }

    // ASYNC: Only wait until the next server tick. Keep the task and its
    // result so a late error reaches the ticker and shutdown can drain it.
    async fn submit<F, Fut>(
        &mut self,
        route_snapshot: Option<Arc<pumpkin_world::region::RegionChunkRoutes>>,
        routes: impl Iterator<Item = impl Into<TurnRoutes>>,
        deadline: Instant,
        run: F,
    ) -> TickResult
    where
        F: FnOnce(Arc<[Turn]>) -> Fut,
        Fut: Future<Output = TickResult> + Send + 'static,
    {
        let turns: Arc<[Turn]> = routes
            .map(|routes| Turn {
                routes: routes.into(),
                done: AtomicBool::new(false),
                waiter: std::sync::OnceLock::new(),
            })
            .collect();
        if turns.is_empty() {
            return Ok(());
        }
        let task = tokio::spawn(run(turns.clone()));
        let index = self.frames.len();
        self.frames.push(TickFrame {
            route_snapshot,
            player_origins: Vec::new(),
            pending_entities: Vec::new(),
            late_selection: None,
            turns,
            task,
            waited_next_tick: false,
        });
        self.wait_for_frame(index, deadline).await
    }

    pub(super) async fn begin_tick(
        &mut self,
        world: &Arc<World>,
        time: Option<RegionTickTime>,
    ) -> Result<DeferredRegions, RegionAccessError> {
        self.selection = None;
        let Some(time) = time else {
            self.reap(None).await?;
            world.maintain_regions().await?;
            return Ok(DeferredRegions::default());
        };
        self.finish_previous_turn(world, time.now + time.interval)
            .await?;
        self.reap(Some(time.now + time.interval)).await?;
        world.try_maintain_regions()?;
        let pending = self.pending_turns(world);
        let mut deferred = world
            .regions()
            .begin_tick_with_turns(time, &pending.routes, &pending.origins)
            .await;
        pending.defer_players(&mut deferred);
        let pending_entities = pending.entities;
        // New player jobs could otherwise keep queued transfers waiting indefinitely.
        if !world.pending_portal_teleports.is_empty() || !world.pending_mounts.is_empty() {
            world
                .drain_pending_transfers(
                    Some((&deferred, time.now + time.interval)),
                    pending_entities.clone(),
                    &mut self.transfers,
                )
                .await?;
        }
        if !pending_entities.is_empty() {
            self.selection = Some(Arc::new(EntitySelection::capture(world, pending_entities)));
        }
        Ok(deferred)
    }

    // A lone region that runs slightly late would otherwise skip every other tick.
    async fn finish_previous_turn(&mut self, world: &World, deadline: Instant) -> TickResult {
        if let [frame] = self.frames.as_mut_slice()
            && !frame.waited_next_tick
            && let [turn] = frame.turns.as_ref()
            && !turn.done.load(Ordering::Acquire)
            && let [route] = &*turn.routes
            && world.regions().is_only_region(*route)
        {
            frame.waited_next_tick = true;
            self.wait_for_frame(0, deadline).await?;
        }
        Ok(())
    }

    async fn wait_for_frame(&mut self, index: usize, deadline: Instant) -> TickResult {
        match tokio::time::timeout_at(deadline.into(), &mut self.frames[index].task).await {
            Err(_) => Ok(()),
            Ok(result) => {
                self.frames.swap_remove(index);
                result.map_err(|err| SchedulerError::Backend(err.to_string()))?
            }
        }
    }
}

/// A player alone in a region can tick, push nearby entities and pick up
/// items on one worker. A teleport during any of those steps can change
/// which regions the next step needs.
#[derive(Default)]
struct LocalPlayerTick {
    terrain_deadline: Option<Instant>,
    players: Vec<Arc<Player>>,
    ticked: bool,
    push: bool,
}

impl LocalPlayerTick {
    fn try_run(
        &mut self,
        world: &Arc<World>,
        server: &Server,
        route: RegionRoute,
    ) -> Result<bool, SchedulerError> {
        let [player] = self.players.as_slice() else {
            return Ok(false);
        };
        let directory = world.regions();
        try_local_turn(world, route, |context, _| {
            self.ticked = world.try_tick_player(server, player, route, self.terrain_deadline);
            if !self.ticked {
                return Ok(false);
            }
            // A freeze applies to the next tick, even if this one missed its deadline.
            self.push = true;
            // A merge for the player's new position may need the region this worker holds.
            if directory.needs_maintenance() && !world.player_route_is_current(player) {
                return Ok(false);
            }
            world.try_player_interactions(context, player, &mut self.push, &super::touch_entities)
        })
    }

    // ASYNC: Wait for the new regions and resume at the first unfinished step.
    async fn finish(self, world: &Arc<World>, server: &Arc<Server>) -> TickResult {
        if !self.ticked {
            return world
                .tick_players(server, &self.players, true, self.terrain_deadline)
                .await;
        }
        world.publish_player_routes(&self.players).await?;
        world
            .run_player_interaction_batch(self.players, self.push, super::touch_entities)
            .await
    }
}

impl World {
    // ASYNC: A packet that moves a player can need several regions before it finishes.
    pub(super) async fn tick_player_groups(
        self: &Arc<Self>,
        server: &Arc<Server>,
        ticks: &mut RegionalTicks,
        deferred: &mut DeferredRegions,
        time: RegionTickTime,
        packets: bool,
    ) -> Result<Option<PacketBarrier>, RegionAccessError> {
        let players = if packets {
            self.packet_players(deferred)
        } else {
            self.ticking_players(deferred)
        };
        if players.is_empty() {
            return Ok(None);
        }
        ticks
            .player_phase(
                self,
                server,
                &players,
                deferred,
                time,
                if packets {
                    NextPhase::Chunks
                } else {
                    NextPhase::Entities
                },
            )
            .await
    }

    fn player_groups(
        &self,
        players: &[Arc<Player>],
        packets: bool,
    ) -> Vec<(Vec<RegionRoute>, PlayerGroup)> {
        if let Some(route) = self.single_player_region(players.iter()) {
            let (players, idle_viewers): (Vec<_>, _) = players
                .iter()
                .cloned()
                .partition(|player| !packets || player.needs_packet_processing());
            return if players.is_empty() {
                Vec::new()
            } else {
                vec![(
                    vec![route],
                    PlayerGroup {
                        players,
                        idle_viewers,
                    },
                )]
            };
        }
        // An idle viewer receives the group's broadcasts without taking an input turn.
        let mut idle = FxHashMap::<_, Vec<_>>::default();
        let mut items = Vec::new();
        for player in players {
            let Some(route) = self
                .regions()
                .published_region_for_member(player.get_entity().region_member())
            else {
                continue;
            };
            if packets && !player.needs_packet_processing() {
                idle.entry(route).or_default().push(player.clone());
                continue;
            }
            let mut routes = self.player_turn_routes(player, route);
            if !packets {
                routes.extend(self.player_interaction_regions(player));
            }
            items.push((routes, player.clone()));
        }
        group_region_work(items)
            .map(|(routes, players)| {
                let idle_viewers = routes
                    .values()
                    .filter_map(|route| idle.remove(route))
                    .flatten()
                    .collect();
                (
                    routes.into_values().collect(),
                    PlayerGroup {
                        players,
                        idle_viewers,
                    },
                )
            })
            .collect()
    }

    // If a merge has to wait for a callback, leave it pending. The other
    // regions can tick, and the next update will retry the merge.
    pub(in crate::world) fn try_maintain_regions(&self) -> Result<(), SchedulerError> {
        use futures::FutureExt;
        self.maintain_regions().now_or_never().unwrap_or(Ok(()))
    }

    // ASYNC: Each group can finish and become eligible for the next tick independently.
    pub(super) async fn tick_regions(
        self: &Arc<Self>,
        server: &Arc<Server>,
        ticks: &mut RegionalTicks,
        deferred: &mut DeferredRegions,
        time: RegionTickTime,
        snapshot: Arc<TickSnapshot>,
    ) -> TickResult {
        if let Some(selection) = &ticks.selection {
            selection.pin_area(self);
        }
        self.tick_chunk_groups(ticks, deferred, time, snapshot)
            .await?;
        self.tick_block_events(deferred).await?;
        self.encoded_chunk_cache.clear();
        let _ = self
            .tick_player_groups(server, ticks, deferred, time, false)
            .await?;
        // Only the world tick drains transfers. A late turn could otherwise
        // retry a transfer meant for the next tick.
        self.try_maintain_regions()?;
        if self.level.chunk_save_hook.load().is_none() {
            self.attach_level_hooks();
        }
        let players = self.ticking_players(deferred);
        let selected = players.clone();
        let active = ticks.selection.take().map_or_else(
            || self.ticking_chunks(deferred),
            |origins| origins.chunks(self, deferred),
        );
        let planned = active.clone();
        let skipped = deferred.clone();
        let server = server.clone();
        let planning = server.clone();
        let work = self
            .run_simulation(move |world| {
                if let Some(selection) = &planned.entities {
                    selection.pin_arrivals(&world.entities.load());
                }
                let tracking = world.entity_tracker.tracking_groups(&world, &planned)?;
                let mut entities = world.prepare_entity_ticks(&planning, &selected, planned);
                entities.deferred = None;
                let mut work = TickWork {
                    regions: super::EntityRegions::for_local_turns(&world, &entities, &planning)?,
                    entities: Arc::new(entities),
                    tracking,
                    server: planning,
                    ring: FxHashMap::default(),
                    first_turns: Vec::new(),
                };
                let groups = work.groups(&world, &selected, &skipped)?;
                let revision = world.regions().revision();
                (work.regions.revision == revision && work.tracking.revision == revision)
                    .then(|| (Arc::new(work), groups))
            })
            .await?;
        let Some((work, groups)) = work else {
            // Commands and unbounded interactions need the ordered world path.
            ticks.reap(None).await?;

            self.tick_entity_phases(&server, players, active).await?;
            return Ok(());
        };
        let world = self.clone();
        let EntityTickGroups {
            routes,
            local,
            shared,
        } = groups;
        let next = ticks.frames.len();
        let executing = work.clone();
        ticks
            .submit(
                Some(work.regions.chunk_routes.clone()),
                routes.into_iter(),
                time.now + time.interval,
                move |turns| executing.run(world, turns, local, shared),
            )
            .await?;
        if let Some(frame) = ticks.frames.get_mut(next) {
            frame.keep_pending_entities(&work);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
