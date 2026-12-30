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
//! For example, a player can see an entity in another region. Updating what
//! the player sees may require access to both regions. [`TickPlan`] groups
//! these updates with the entity ticks they depend on.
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
use pumpkin_world::{
    chunk_system::ChunkPos,
    level::{TickData, TickSnapshot},
    region::{DeferredRegions, RegionTickTime},
};
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};
use tokio::task::JoinHandle;

use super::{
    ChunkTick, EntityTicks, Server, World,
    entity::{EntityPhase, IslandSchedule},
};
use crate::{
    entity::{EntityBase, player::Player},
    world::{
        PendingWeather, VehicleRideStart,
        entity_tracker::{TrackingBatch, TrackingGroups, TrackingRegion},
        region::{RegionAccessError, group_region_work},
    },
};

type TickResult = Result<(), RegionAccessError>;
type PendingLightning = crossbeam::queue::SegQueue<ChunkPos>;

/// A worker can start the callbacks as soon as it has the region. Otherwise
/// the world needs the original lists to group them by their current routes.
enum ChunkWork {
    Callbacks(TickData, i64),
    Running(i64),
    Weather(Option<PendingWeather>),
}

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
                Ok(false) | Err(SchedulerError::StaleRegion { .. } | SchedulerError::Stopped) => {
                    Ok((*index, std::mem::take(item)))
                }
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
    local?;
    results.into_iter().collect()
}

/// Identifies the turn responsible for a player until it finishes.
struct PlayerOrigin {
    turn: usize,
    player: i32,
    chunk: pumpkin_world::chunk_system::ChunkPos,
}

/// Keeps the turns submitted together and the task driving them.
///
/// Check the individual turns to see which regions can advance. Join the
/// task to collect errors or to wait for the whole group during shutdown.
struct Frame {
    route_snapshot: Option<Arc<pumpkin_world::region::RegionChunkRoutes>>,
    player_origins: Vec<PlayerOrigin>,
    turns: Arc<[Turn]>,
    task: JoinHandle<TickResult>,
}

impl Frame {
    /// Pairs each deferred turn with the index of the callback it must wait for.
    fn defer_unfinished_turns(
        &mut self,
        world: &World,
        deferred: &mut DeferredRegions,
    ) -> (Vec<usize>, Vec<Turn>) {
        let mut indices = Vec::new();
        let mut remaining = Vec::new();
        for (i, turn) in self.turns.iter().enumerate() {
            if turn.done.load(Ordering::Acquire) {
                continue;
            }
            let routes: FxHashSet<_> = turn
                .routes
                .iter()
                .copied()
                .filter(|route| !deferred.contains(*route))
                .collect();
            if routes.is_empty() {
                continue;
            }
            let selection = world.regions().defer_regions_from_snapshot(
                deferred,
                &routes,
                self.route_snapshot.as_deref(),
            );
            turn.waiter.get_or_init(Default::default);
            indices.push(i);
            remaining.push(Turn {
                routes: TurnRoutes::Late(routes.into_iter().collect(), Box::new(selection)),
                done: AtomicBool::new(false),
                waiter: std::sync::OnceLock::new(),
            });
        }
        // Use the same completion decision for both halves of the handoff.
        // A second read of turn.done could disagree with the one above.
        self.player_origins.retain_mut(|origin| {
            let Ok(index) = indices.binary_search(&origin.turn) else {
                return false;
            };
            origin.turn = index;
            deferred.defer_player(origin.player, Some(origin.chunk));
            true
        });
        if !remaining.is_empty() {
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
                if deferred.contains_chunk(chunk)
                    && let Some(turn) = remaining.iter().position(|turn| {
                        matches!(&turn.routes, TurnRoutes::Late(_, selection) if !selection.contains_chunk(chunk))
                    })
                {
                    self.player_origins.push(PlayerOrigin { turn, player: id, chunk });
                }
            }
            for turn in &mut remaining {
                if let TurnRoutes::Late(_, selection) = &mut turn.routes {
                    selection.copy_player_selection(deferred);
                }
            }
        }
        (indices, remaining)
    }
}

/// Tracks the regional work a world has started but has yet to collect.
///
/// At the start of a server tick, call [`Self::reap`] to collect finished
/// tasks, then use [`Self::running`] to leave unfinished regions out of the
/// new tick. A manual tick or a freeze must wait for all of the tasks.
///
/// The world keeps this state across ticks so that an error in a late
/// callback still reaches the server.
#[derive(Default)]
pub(in crate::world) struct RegionalTicks {
    pub(in crate::world) closed: bool,
    frames: Vec<Frame>,
    pub(super) rides: RideStarts,
    pending: Arc<std::sync::Mutex<PendingGameplay>>,
    pending_lightning: Arc<PendingLightning>,
    world: std::sync::Weak<World>,
}

/// Packet and entity turns can finish in different callbacks. Move the
/// original sample to the turn that owns each rider, including late turns.
#[derive(Default)]
pub(super) struct RideStarts(FxHashMap<i32, VehicleRideStart>);

impl RideStarts {
    pub(super) fn capture(world: &World, players: &[Arc<Player>]) -> Self {
        Self(
            players
                .iter()
                .filter_map(|player| {
                    world
                        .capture_vehicle_ride(player)
                        .map(|ride| (player.entity_id(), ride))
                })
                .collect(),
        )
    }

    fn take_players(
        &mut self,
        world: &World,
        players: &[Arc<Player>],
    ) -> Vec<Option<VehicleRideStart>> {
        let mut rides = Vec::new();
        for player in players {
            let start = self.0.remove(&player.entity_id());
            let continuing = start.as_ref().is_some_and(|ride| {
                Arc::ptr_eq(&ride.player, player)
                    && ride.attachment == player.get_entity().riding_revision()
            });
            if start.is_some() {
                rides.push(start);
            }
            if !continuing && let Some(ride) = world.capture_vehicle_ride(player) {
                rides.push(Some(ride));
            }
        }
        rides
    }

    pub(super) fn finish(
        mut self,
        world: &World,
        players: &[Arc<Player>],
    ) -> Vec<Option<VehicleRideStart>> {
        let mut rides = self.take_players(world, players);
        rides.extend(self.0.into_values().map(Some));
        rides
    }
}

#[derive(Default)]
struct PendingGameplay {
    raids: usize,
    spawners: std::collections::VecDeque<(crate::world::SpecialSpawners, usize)>,
}

impl PendingGameplay {
    fn enqueue(&mut self, spawners: crate::world::SpecialSpawners) {
        if let Some((last, count)) = self.spawners.back_mut()
            && *last == spawners
        {
            *count += 1;
        } else {
            self.spawners.push_back((spawners, 1));
        }
    }

    fn take(&mut self, limit: usize) -> Self {
        let mut batch = Self {
            raids: self.raids.min(limit),
            ..Self::default()
        };
        self.raids -= batch.raids;
        let mut remaining = limit;
        while remaining > 0
            && let Some((step, count)) = self.spawners.front_mut()
        {
            let n = remaining.min(*count);
            batch.spawners.push_back((*step, n));
            remaining -= n;
            *count -= n;
            if *count == 0 {
                self.spawners.pop_front();
            }
        }
        batch
    }
}

impl RegionalTicks {
    fn pending(&self) -> std::sync::MutexGuard<'_, PendingGameplay> {
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn has_pending_gameplay(&self) -> bool {
        let pending = self.pending();
        pending.raids != 0 || !pending.spawners.is_empty() || !self.pending_lightning.is_empty()
    }

    pub(super) fn is_idle(&self) -> bool {
        self.frames.is_empty() && !self.has_pending_gameplay()
    }

    /// Returns the routes still in use, including any new routes for the
    /// cells of a delayed turn.
    pub(super) fn running(&self, world: &World) -> FxHashSet<RegionRoute> {
        let mut routes = FxHashSet::default();
        for frame in &self.frames {
            for turn in frame.turns.iter() {
                if !turn.done.load(Ordering::Acquire) {
                    routes.extend(turn.routes.iter().copied());
                    if let TurnRoutes::Late(_, selection) = &turn.routes {
                        world.regions().current_routes(selection, &mut routes);
                    }
                }
            }
            if let Some(snapshot) = &frame.route_snapshot {
                world
                    .regions()
                    .include_replacement_regions(snapshot, &mut routes);
            }
        }
        routes
    }

    /// A player who has moved out of a late region still has a tick in progress there.
    pub(super) fn defer_pending_players(&self, deferred: &mut DeferredRegions) {
        for frame in &self.frames {
            for origin in &frame.player_origins {
                if !frame.turns[origin.turn].done.load(Ordering::Acquire) {
                    deferred.defer_player(origin.player, None);
                }
            }
        }
    }

    /// Collects finished tasks and returns the first error, if any.
    ///
    /// With `wait` set, this also joins the tasks that were still running
    /// when the call started. A failed task does not stop the others from
    /// finishing.
    // ASYNC: A manual tick, freeze or shutdown must wait for outstanding callbacks.
    pub(in crate::world) async fn reap(&mut self, wait: bool) -> TickResult {
        let mut failure = None;
        let mut i = 0;
        while i < self.frames.len() {
            if wait || self.frames[i].task.is_finished() {
                let result = (&mut self.frames[i].task)
                    .await
                    .unwrap_or_else(|err| Err(SchedulerError::Backend(err.to_string()).into()));
                self.frames.swap_remove(i);
                if let Err(err) = result {
                    failure.get_or_insert(err);
                }
            } else {
                i += 1;
            }
        }
        // A busy region can outlast a storm. Discard its strikes now so
        // they cannot fire if another storm starts before replay.
        if !self.pending_lightning.is_empty()
            && let Some(world) = self.world.upgrade()
            && !world.is_thunderstorm()
        {
            while self.pending_lightning.pop().is_some() {}
        }
        if self.has_pending_gameplay()
            && let Some(world) = self.world.upgrade()
        {
            self.replay(&world, wait).await?;
        }
        failure.map_or(Ok(()), Err)
    }

    async fn replay(&self, world: &Arc<World>, wait: bool) -> TickResult {
        let pending = self.pending.clone();
        let strikes = self.pending_lightning.clone();
        // Catch up one extra tick at a time. A manual tick or unload drains the queue.
        let limit = if wait { usize::MAX } else { 2 };
        let apply = move |world: &Arc<World>, ()| {
            // A cancelled unload must leave the queue intact until every owner admits us.
            let batch = pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take(limit);
            let _scope = super::ChunkTickScope::enter(world, rustc_hash::FxHashSet::default());
            for _ in 0..batch.raids {
                world.tick_raids();
            }
            while let Some(chunk) = strikes.pop() {
                if world.level.is_chunk_loaded(&chunk) && world.is_thunderstorm() {
                    world.tick_thunder(chunk);
                }
            }
            for (spawners, count) in batch.spawners {
                for _ in 0..count {
                    world.tick_special_spawners(spawners);
                }
            }
        };
        if wait {
            world
                .run_shared_gameplay(move |world| apply(&world, ()))
                .await?;
        } else {
            // Unfinished frames can alternate indefinitely. Only the owners need to be free.
            world
                .run_simulation(move |world| world.try_shared_gameplay((), apply))
                .await??;
        }
        Ok(())
    }

    pub(super) async fn tick_raids(&mut self, world: &Arc<World>) -> TickResult {
        self.world = Arc::downgrade(world);
        self.pending().raids += 1;
        self.replay(world, false).await
    }

    pub(in crate::world) async fn close(&mut self) -> TickResult {
        self.closed = true;
        self.reap(true).await
    }

    // ASYNC: Let each player group release its regions as soon as it finishes.
    async fn player_phase(
        &mut self,
        world: &Arc<World>,
        server: &Arc<Server>,
        groups: Vec<(Vec<RegionRoute>, Vec<Arc<Player>>)>,
        deferred: &mut DeferredRegions,
        time: RegionTickTime,
        phase: NextPhase,
    ) -> Result<Option<PacketBarrier>, RegionAccessError> {
        let origins = groups
            .iter()
            .enumerate()
            .flat_map(|(index, (_, players))| {
                players.iter().map(move |player| PlayerOrigin {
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
        self.submit(
            Some(world),
            routes.into_iter(),
            time.now + time.interval,
            move |turns| async move {
                let mut local = Vec::new();
                let mut shared = Vec::new();
                for (index, players) in jobs.into_iter().enumerate() {
                    if matches!(phase, NextPhase::Entities)
                        && players.len() == 1
                        && turns[index].routes.len() == 1
                    {
                        local.push((
                            index,
                            LocalPlayerTick {
                                players,
                                ..LocalPlayerTick::default()
                            },
                        ));
                    } else {
                        shared.push((index, players));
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
                let shared_ticks =
                    futures::future::join_all(shared.into_iter().map(|(index, players)| {
                        let turn = &turns[index];
                        let world = &worker;
                        let server = &server;
                        async move {
                            if matches!(phase, NextPhase::Chunks) {
                                world.process_packet_batch(server, players).await?;
                            } else {
                                world.tick_players(server, &players).await?;
                            }
                            turn.complete();
                            Ok::<_, RegionAccessError>(())
                        }
                    }));
                let (result, shared) = futures::join!(local_ticks, shared_ticks);
                result?;
                shared.into_iter().collect()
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
        let (indices, remaining) = frame.defer_unfinished_turns(world, deferred);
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
        self.world = Arc::downgrade(&world);
        let strikes = self.pending_lightning.clone();
        let prior = self.frames.swap_remove(index);
        let mut late_rides: Vec<_> = (0..remaining.len())
            .map(|_| RideStarts::default())
            .collect();
        for origin in &prior.player_origins {
            if let Some(ride) = self.rides.0.remove(&origin.player) {
                late_rides[origin.turn].0.insert(origin.player, ride);
            }
        }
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
                    indices.into_iter().zip(pending.iter()).zip(late_rides).map(
                        |((i, turn), rides)| {
                            let original = &originals[i];
                            let strikes = &strikes;
                            let packet_tick = packet_tick.clone();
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
                                            selection.as_ref().clone(),
                                            phase,
                                            packet_tick,
                                            strikes,
                                            rides,
                                        )
                                        .await?;
                                }
                                turn.complete();
                                Ok::<_, RegionAccessError>(())
                            }
                        },
                    ),
                )
                .await;
                results.into_iter().collect::<TickResult>()
            };
            let (first, rest) = futures::join!(drive, resume);
            first?;
            rest
        });
        self.frames.push(Frame {
            route_snapshot: None,
            player_origins: prior.player_origins,
            turns,
            task,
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
        world: Option<&World>,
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
        let route_snapshot = world.map(|world| world.regions().tick_route_snapshot());
        let task = tokio::spawn(run(turns.clone()));
        let index = self.frames.len();
        self.frames.push(Frame {
            route_snapshot,
            player_origins: Vec::new(),
            turns,
            task,
        });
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
        if directory.needs_maintenance() {
            return Ok(false);
        }
        directory
            .scheduler(route)?
            .owner()
            .try_run(|context| {
                self.ticked = world.try_tick_player(server, player, route);
                if !self.ticked {
                    return Ok(false);
                }
                self.push = server.tick_rate_manager.runs_normally();
                // A move may need a merge. Release this region before waiting
                // for the map to include the player's new position.
                if directory.needs_maintenance() {
                    return Ok(false);
                }
                world.try_player_interactions(
                    context,
                    player,
                    &mut self.push,
                    &super::touch_entities,
                )
            })?
            .unwrap_or(Ok(false))
    }

    // ASYNC: Wait for the new regions and resume at the first unfinished step.
    async fn finish(self, world: &Arc<World>, server: &Arc<Server>) -> TickResult {
        if !self.ticked {
            return world.tick_players(server, &self.players).await;
        }
        world.maintain_regions().await?;
        world
            .run_player_interaction_batch(self.players, self.push, super::touch_entities)
            .await
    }
}

/// Entity ticks and tracking updates that can start in a single region.
///
/// Most regions can use both lists straight from the tick plan. If a mob
/// picks up a passenger or gains a viewer, the rest of the batch may need
/// another region. In that case, `pending` takes the place of both indices.
#[derive(Default)]
struct LocalEntityTicks {
    entity_group: usize,
    tracking_group: usize,
    pending: Option<Box<EntityTickBatch>>,
}

/// The entity ticks and tracking updates still due for a group of regions.
///
/// A leash can tie a mob to a fence in another region. If the mob needs
/// both regions, the scheduler can retry its tick without ticking the mobs
/// that came before it a second time.
#[derive(Default)]
struct EntityTickBatch {
    rides: Vec<Option<VehicleRideStart>>,
    island_schedule: Option<IslandSchedule>,
    players: Vec<Arc<Player>>,
    entities: Vec<usize>,
    tracking: Vec<usize>,
}

/// One region's part of the tick before the scheduler groups interacting regions.
/// A region may have only block entities to tick, in which case both indices are absent.
#[derive(Default)]
struct RegionTickPlan {
    players: Vec<Arc<Player>>,
    entity_group: Option<usize>,
    tracking_group: Option<usize>,
}

/// Divides the entity phase into batches that can start locally and batches
/// that must wait for all their regions. Each entry indexes the same list of
/// routes so the world can track which regions have finished.
struct EntityTickGroups {
    routes: Vec<TurnRoutes>,
    local: Vec<(usize, LocalEntityTicks)>,
    shared: Vec<(usize, EntityTickBatch)>,
}

impl EntityTickGroups {
    fn with_capacity(count: usize) -> Self {
        Self {
            routes: Vec::with_capacity(count),
            local: Vec::with_capacity(count),
            shared: Vec::new(),
        }
    }

    fn push_cached(&mut self, route: RegionRoute, entities: usize, tracking: usize) {
        self.local.push((
            self.routes.len(),
            LocalEntityTicks {
                entity_group: entities,
                tracking_group: tracking,
                pending: None,
            },
        ));
        self.routes.push(TurnRoutes::Local(route));
    }

    fn push_region(&mut self, plan: &TickPlan, route: RegionRoute, job: RegionTickPlan) {
        if job.players.is_empty()
            && let (Some(entities), Some(tracking)) = (job.entity_group, job.tracking_group)
        {
            self.push_cached(route, entities, tracking);
            return;
        }
        let group = job.entity_group.map(|index| &plan.regions.groups[index]);
        let work = EntityTickBatch {
            rides: Vec::new(),
            players: job.players,
            entities: group.map(|group| group.indices.clone()).unwrap_or_default(),
            island_schedule: group.and_then(|group| group.island_schedule.clone()),
            tracking: job.tracking_group.into_iter().collect(),
        };
        self.push(TurnRoutes::Local(route), work);
    }

    fn push(&mut self, routes: TurnRoutes, work: EntityTickBatch) {
        let index = self.routes.len();
        if routes.len() == 1 {
            self.local.push((
                index,
                LocalEntityTicks {
                    pending: Some(Box::new(work)),
                    ..LocalEntityTicks::default()
                },
            ));
        } else {
            self.shared.push((index, work));
        }
        self.routes.push(routes);
    }
}

/// Pairs the entities due to tick with the tracking updates that follow them.
///
/// Build the plan after player movement and portal transfers. [`Self::groups`]
/// can then put entities that share a viewer or can affect one another in
/// the same turn. The plan holds the lists that the workers index until all
/// of those turns finish.
struct TickPlan {
    regions: Arc<super::EntityRegions>,
    // Piston movement can change while the loaded chunk list stays the same.
    ring: FxHashMap<RegionRoute, Vec<ChunkPos>>,
    entities: Arc<EntityTicks>,
    tracking: Arc<TrackingGroups>,
    server: Arc<Server>,
    // Indexed like regions.groups. Only the first mob can tick before
    // another entity in the region has a chance to change its reach.
    first_turns: Vec<Option<u64>>,
}

impl TickPlan {
    fn entity_dependencies(&mut self, world: &World) -> Option<Vec<Vec<RegionRoute>>> {
        let regions = &self.regions;
        // With a single published owner, no second group can run ahead of
        // a shared turn. The worker still checks global work before ticking.
        if regions.groups.len() <= 1 && !world.regions().has_multiple_regions() {
            return Some(Vec::new());
        }
        self.first_turns.resize(regions.groups.len(), None);
        let scan = |mut links: Vec<_>, route: RegionRoute, indices: &[usize]| {
            let mut first_local = false;
            for (offset, &index) in indices.iter().enumerate() {
                let entity = self.entities.entity(index);
                let routes = world.entity_routes_except(
                    &self.entities,
                    entity,
                    &self.server,
                    Some(route),
                )?;
                // Only an empty result rules out links and passengers. A list
                // containing just this route can still include a leash holder.
                if offset == 0 && routes.is_empty() {
                    first_local = entity
                        .get_mob()
                        .is_some_and(crate::entity::mob::Mob::has_audited_tick);
                }
                if !routes.is_empty() && routes.as_slice() != [route] {
                    links.push(routes);
                }
            }
            Some((links, first_local))
        };
        let merge = |mut left: Vec<_>, right: Vec<_>| {
            left.extend(right);
            Some(left)
        };
        regions
            .groups
            .par_iter()
            .zip(self.first_turns.par_iter_mut())
            .try_fold(Vec::new, |links, (group, first)| {
                let route = group.scheduler.route();
                if group.island_schedule.is_none()
                    || !self.entities.should_split(group.indices.len())
                {
                    // Read the count before inspecting the mob. An operation that
                    // overlaps the scan must finish before try_run can succeed.
                    let completed = group.scheduler.owner().completed_operations();
                    let (links, local) = scan(links, route, &group.indices)?;
                    *first = local.then_some(completed);
                    return Some(links);
                }
                // Check large regions in parallel too. Every island waits for
                // this pass to identify cross-region interactions.
                let dependencies = group
                    .indices
                    .par_chunks(16)
                    .try_fold(Vec::new, |links, chunk| {
                        scan(links, route, chunk).map(|(links, _)| links)
                    })
                    .try_reduce(Vec::new, merge)?;
                merge(links, dependencies)
            })
            .try_reduce(Vec::new, merge)
    }

    // The entity list and the tracker can change independently. If their
    // regions no longer match, build the groups from both lists below.
    fn local_groups(&self) -> Option<EntityTickGroups> {
        let mut jobs = EntityTickGroups::with_capacity(self.tracking.regions.len());
        for (tracking, group) in self.tracking.regions.iter().enumerate() {
            let route = group.scheduler.route();
            let entities = *self.regions.by_route.get(&route)?;
            jobs.push_cached(route, entities, tracking);
        }
        Some(jobs)
    }

    fn add_block_entity_regions(
        &self,
        world: &World,
        loaded: &[ChunkPos],
        jobs: &mut FxHashMap<RegionRoute, RegionTickPlan>,
    ) -> Option<()> {
        // Worlds can retain many more block entities than fit inside the
        // simulation distance. Start with the smaller set.
        if loaded.len() < world.block_entities.len() {
            for &pos in loaded {
                if self.entities.active_chunks.includes(pos)
                    && world.block_entities.contains_key(&pos)
                {
                    jobs.entry(self.regions.chunk_routes.region_at(pos)?)
                        .or_default();
                }
            }
        } else if !world.block_entities.is_empty() {
            for entry in &world.block_entities {
                let pos = *entry.key();
                if self.entities.active_chunks.contains(pos) {
                    jobs.entry(self.regions.chunk_routes.region_at(pos)?)
                        .or_default();
                }
            }
        }
        Some(())
    }

    /// Groups work that needs access to the same regions.
    ///
    /// Returns `None` if the world cannot determine a complete set of regions
    /// for every interaction. The caller must then use the ordered tick path
    /// before starting any of these callbacks.
    fn groups(
        &mut self,
        world: &Arc<World>,
        players: &[Arc<Player>],
        deferred: &DeferredRegions,
    ) -> Option<EntityTickGroups> {
        let mut jobs: FxHashMap<RegionRoute, RegionTickPlan> = FxHashMap::default();
        let mut links = Vec::new();
        for player in players {
            let route = world
                .published_member_route(player.get_entity().region_member())
                .ok()?;
            jobs.entry(route).or_default().players.push(player.clone());
            let mut routes = world.player_pickup_regions(player, Some(route));
            routes.extend(TrackingBatch::routes_for(
                world,
                std::slice::from_ref(player),
                &[],
            )?);
            if routes.iter().any(|&other| other != route) {
                routes.push(route);
                links.push(routes);
            }
        }
        links.extend(self.entity_dependencies(world)?);
        let regions = &self.regions;
        // Build the shared list before workers start. Each worker checks
        // for chunks that finished loading during the entity turns.
        let chunks = regions.block_entity_chunks(world, &self.entities);
        if players.is_empty()
            && links.is_empty()
            && deferred.is_empty()
            && world.block_entities.is_empty()
            && self.tracking.regions.len() == regions.groups.len()
            && self.tracking.regions.iter().all(TrackingRegion::unwatched)
            && let Some(groups) = self.local_groups()
        {
            return Some(groups);
        }
        for (index, group) in regions.groups.iter().enumerate() {
            let route = group.scheduler.route();
            jobs.entry(route).or_default().entity_group = Some(index);
        }
        for (index, region) in self.tracking.regions.iter().enumerate() {
            let route = region.scheduler.route();
            if deferred.contains(route) {
                continue;
            }
            if region.entities.iter().any(|tracked| tracked.has_viewers()) {
                let routes = TrackingBatch::routes_for(world, &[], &region.entities)?;
                if routes.iter().any(|&other| other != route) {
                    links.push(routes);
                }
            }
            jobs.entry(route).or_default().tracking_group = Some(index);
        }
        self.add_block_entity_regions(world, &chunks.loaded, &mut jobs)?;
        for chunk in world.moving_block_chunks(&self.entities.active_chunks) {
            let route = regions.chunk_routes.region_at(chunk)?;
            jobs.entry(route).or_default();
            self.ring.entry(route).or_default().push(chunk);
        }
        let mut groups = EntityTickGroups::with_capacity(jobs.len());
        if links.is_empty() {
            for (route, work) in jobs {
                groups.push_region(self, route, work);
            }
            return Some(groups);
        }
        // A leash, passenger or player view can connect several regions. Preserve
        // the world's entity order within each connected group.
        let items = links
            .into_iter()
            .map(|routes| (routes, None))
            .chain(
                jobs.into_iter()
                    .map(|(route, job)| (vec![route], Some(job))),
            )
            .collect();
        for (routes, mut jobs) in group_region_work(items) {
            if routes.len() == 1
                && let [Some(job)] = jobs.as_mut_slice()
            {
                groups.push_region(self, *routes.values().next()?, std::mem::take(job));
                continue;
            }
            let mut work = EntityTickBatch::default();
            for job in jobs.into_iter().flatten() {
                if let Some(index) = job.entity_group {
                    let group = &regions.groups[index];
                    work.entities.extend_from_slice(&group.indices);
                    if routes.len() == 1 {
                        work.island_schedule.clone_from(&group.island_schedule);
                    }
                }
                work.players.extend(job.players);
                work.tracking.extend(job.tracking_group);
            }
            work.entities.sort_unstable();
            groups.push(TurnRoutes::Shared(routes.into_values().collect()), work);
        }
        Some(groups)
    }
}

impl LocalEntityTicks {
    fn weight(&self, plan: &TickPlan) -> usize {
        let Some(work) = &self.pending else {
            return plan.regions.groups[self.entity_group].indices.len();
        };
        work.entities.len()
            + work.players.len()
            + work
                .tracking
                .iter()
                .map(|&i| plan.tracking.regions[i].entities.len())
                .sum::<usize>()
    }

    /// Returns `false` if the region is busy or a callback needs another region.
    /// Pass the unfinished batch to [`EntityTickBatch::finish`] in either case.
    fn try_run(
        &mut self,
        world: &Arc<World>,
        plan: &TickPlan,
        route: RegionRoute,
    ) -> Result<bool, SchedulerError> {
        let revision = world.regions().revision();
        if plan.regions.revision != revision || plan.tracking.revision != revision {
            return Ok(false);
        }
        let index = if self.pending.is_some() {
            plan.regions.by_route.get(&route).copied()
        } else {
            Some(self.entity_group)
        };
        let scheduler;
        let owner = if let Some(index) = index {
            let group = &plan.regions.groups[index];
            debug_assert_eq!(group.scheduler.route(), route);
            group.scheduler.owner()
        } else {
            scheduler = world.regions().scheduler(route)?;
            scheduler.owner()
        };
        owner
            .try_run(|context| {
                let checked = index
                    .and_then(|index| plan.first_turns.get(index).copied().flatten())
                    .is_some_and(|count| count == owner.completed_operations());
                self.apply(world, plan, context, checked)
            })?
            .unwrap_or(Ok(false))
    }

    fn apply(
        &mut self,
        world: &Arc<World>,
        plan: &TickPlan,
        context: &RegionContext,
        first_turn_checked: bool,
    ) -> Result<bool, SchedulerError> {
        let current = || world.regions().revision() == plan.regions.revision;
        if !current() {
            return Ok(false);
        }
        let (indices, schedule) = if let Some(work) = &self.pending {
            (&work.entities, work.island_schedule.as_ref())
        } else {
            let group = &plan.regions.groups[self.entity_group];
            (&group.indices, group.island_schedule.as_ref())
        };
        let pending = plan.entities.tick_local(
            world,
            context,
            &plan.server,
            indices,
            schedule,
            first_turn_checked.then_some(plan.regions.revision),
        )?;
        if let Some(work) = &mut self.pending {
            work.entities = pending;
            if !work.entities.is_empty() {
                return Ok(false);
            }
            work.finish_rides(world);
            if !current() || !work.track_local(world, plan, context) {
                return Ok(false);
            }
        } else {
            let group = &plan.tracking.regions[self.tracking_group];
            if !pending.is_empty() || !current() || !group.unwatched() {
                self.pending = Some(Box::new(EntityTickBatch {
                    entities: pending,
                    tracking: vec![self.tracking_group],
                    ..EntityTickBatch::default()
                }));
                return Ok(false);
            }
            group.update_unwatched(world);
        }
        if !current() {
            // The region map changed after tracking. Resolve the chunks again
            // without ticking the entities or sending their updates twice.
            self.pending = Some(Box::default());
            return Ok(false);
        }
        let chunks = plan.regions.block_entity_chunks(world, &plan.entities);
        let route = context.route();
        let positions = chunks.by_route.get(&route);
        let ring = plan.ring.get(&route);
        if positions.is_some() || ring.is_some() {
            world.tick_block_entities_in(
                &plan.entities.active_chunks,
                positions
                    .into_iter()
                    .flatten()
                    .filter(|&&pos| plan.entities.active_chunks.includes(pos))
                    .chain(ring.into_iter().flatten()),
            );
        }
        plan.regions
            .order_spawns(world, &plan.entities, &[context.route()]);
        Ok(true)
    }

    fn into_pending_batch(self, plan: &TickPlan) -> EntityTickBatch {
        match self.pending {
            Some(work) => *work,
            // The region was busy or changed before the first entity could tick.
            None => EntityTickBatch {
                entities: plan.regions.groups[self.entity_group].indices.clone(),
                tracking: vec![self.tracking_group],
                ..EntityTickBatch::default()
            },
        }
    }
}

impl EntityTickBatch {
    fn finish_rides(&mut self, world: &World) {
        world.record_vehicle_rides(std::mem::take(&mut self.rides));
    }

    /// A player can gain or lose sight of an entity during its tick. Keep
    /// tracking on this worker only if the region still covers every viewer.
    fn track_local(&self, world: &World, plan: &TickPlan, context: &RegionContext) -> bool {
        let tracked = match self.tracking.as_slice() {
            [] if self.players.is_empty() => return true,
            [] => &[][..],
            [index] => plan.tracking.regions[*index].entities.as_slice(),
            _ => return false,
        };
        let Some(routes) = TrackingBatch::routes_for(world, &self.players, tracked) else {
            return false;
        };
        if routes.iter().any(|&route| !context.contains_route(route)) {
            return false;
        }
        TrackingBatch::apply_in_region(world, &self.players, tracked);
        true
    }

    fn tracking_batch(&self, plan: &TickPlan) -> TrackingBatch {
        TrackingBatch {
            players: self.players.clone(),
            entities: self
                .tracking
                .iter()
                .flat_map(|&index| plan.tracking.regions[index].entities.iter().cloned())
                .collect(),
        }
    }

    // ASYNC: Movement, passengers and viewers can change which regions the next phase needs.
    async fn finish(
        mut self,
        world: Arc<World>,
        plan: Arc<TickPlan>,
        routes: &[RegionRoute],
    ) -> TickResult {
        if !self.entities.is_empty() {
            world
                .run_entity_phase(
                    &plan.entities,
                    &plan.server,
                    std::mem::take(&mut self.entities),
                    EntityPhase::Tick,
                )
                .await?;
        }
        self.finish_rides(&world);
        plan.regions.order_spawns(&world, &plan.entities, routes);
        if !self.tracking.is_empty() || !self.players.is_empty() {
            world
                .apply_tracking_batches(vec![self.tracking_batch(&plan)])
                .await?;
        }
        // An entity can place or break a block before tracking finishes.
        // Check the live map here, before sending chunks back to the scheduler.
        if world.block_entities.is_empty() {
            return Ok(());
        }
        let grouped = plan.regions.block_entity_chunks(&world, &plan.entities);
        let chunks = routes
            .iter()
            .filter_map(|route| grouped.by_route.get(route))
            .flatten()
            .copied()
            .filter(|&pos| plan.entities.active_chunks.includes(pos))
            .chain(
                routes
                    .iter()
                    .filter_map(|route| plan.ring.get(route))
                    .flatten()
                    .copied(),
            )
            .collect();
        world
            .run_block_entity_batches(
                plan.entities.active_chunks.clone(),
                grouped.loaded.clone(),
                chunks,
            )
            .await?;
        Ok(())
    }
}

impl TickPlan {
    async fn run(
        self: Arc<Self>,
        world: Arc<World>,
        turns: Arc<[Turn]>,
        local: Vec<(usize, LocalEntityTicks)>,
        shared: Vec<(usize, EntityTickBatch)>,
    ) -> TickResult {
        let plan = self.clone();
        let weights = self.clone();
        let local_ticks = run_local(
            &world,
            &turns,
            local,
            move |turn| turn.weight(&weights),
            move |world, turn, route| turn.try_run(world, &plan, route),
            |index, turn| {
                turn.into_pending_batch(&self).finish(
                    world.clone(),
                    self.clone(),
                    &turns[index].routes,
                )
            },
        );
        let shared_ticks = self.finish_groups(&world, &turns, shared);
        let (local_result, shared_result) = futures::join!(local_ticks, shared_ticks);
        if local_result.is_err() || shared_result.is_err() {
            // A failed turn may have registered entities before the error.
            self.entities.order_spawns(&world, |_| true);
        }
        world.flush_vehicle_drops();
        local_result?;
        shared_result
    }

    async fn finish_groups(
        self: &Arc<Self>,
        world: &Arc<World>,
        turns: &[Turn],
        jobs: Vec<(usize, EntityTickBatch)>,
    ) -> TickResult {
        let results = futures::future::join_all(jobs.into_iter().map(|(index, work)| async move {
            work.finish(world.clone(), self.clone(), &turns[index].routes)
                .await?;
            turns[index].complete();
            Ok::<_, RegionAccessError>(())
        }))
        .await;
        results.into_iter().collect()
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
            let players = self.packet_players(deferred);
            ticks.rides = RideStarts::capture(self, &players);
            players
        } else {
            self.ticking_players(deferred)
        };
        if players.is_empty() {
            return Ok(None);
        }
        let items = players
            .iter()
            .filter(|player| !packets || player.needs_packet_processing())
            .filter(|player| {
                self.regions()
                    .published_region_for_member(player.get_entity().region_member())
                    .is_some()
            })
            .map(|player| {
                let mut routes = self.player_turn_routes(player);
                if !packets {
                    routes.extend(self.player_interaction_regions(player));
                }
                (routes, player.clone())
            })
            .collect();
        let groups = group_region_work(items)
            .map(|(routes, players)| (routes.into_values().collect(), players))
            .collect();
        ticks
            .player_phase(
                self,
                server,
                groups,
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

    fn try_tick_chunk_callbacks(
        self: &Arc<Self>,
        route: RegionRoute,
        data: &TickData,
        started: impl FnOnce(),
    ) -> Result<bool, SchedulerError> {
        let scheduler = self.regions().scheduler(route)?;
        let result = scheduler.owner().try_run(|_| {
            let ticks = ChunkTick::regional(data);
            if !self
                .regions()
                .covers_chunks(route, ticks.clone().map(|tick| tick.chunk()))
            {
                return false;
            }
            started();
            ChunkTick::apply_batch(self, ticks);
            true
        })?;
        Ok(result.unwrap_or(false))
    }

    fn collect_chunk_work(
        self: &Arc<Self>,
        skipped: &DeferredRegions,
        has_pending_spawner_ticks: bool,
        snapshot: Arc<TickSnapshot>,
    ) -> Result<ChunkWork, SchedulerError> {
        let speed = self.level_info.load().game_rules.random_tick_speed;
        let active = self.ticking_chunks(skipped);
        let data = self
            .level
            .collect_regional_chunk_ticks(&active.area, speed, skipped, snapshot);
        self.request_tick_entities(&data);
        if data.block_ticks.is_empty()
            && data.fluid_ticks.is_empty()
            && data.random_ticks.is_empty()
        {
            if has_pending_spawner_ticks || !skipped.is_empty() {
                return Ok(ChunkWork::Running(speed));
            }
            let weather = self.try_weather_and_spawning(active, speed)?;
            return Ok(ChunkWork::Weather(weather));
        }
        Ok(ChunkWork::Callbacks(data, speed))
    }

    // ASYNC: The deadline applies to callbacks. Wait for the worker to confirm
    // which region will run them before deciding what to defer.
    async fn collect_single_region(
        self: &Arc<Self>,
        ticks: &mut RegionalTicks,
        route: RegionRoute,
        deadline: Instant,
        snapshot: Arc<TickSnapshot>,
    ) -> Result<ChunkWork, RegionAccessError> {
        let (send, started) = tokio::sync::oneshot::channel();
        let world = self.clone();
        let mut collection = Box::pin(async move {
            world
                .run_simulation(move |world| {
                    let work =
                        world.collect_chunk_work(&DeferredRegions::default(), false, snapshot)?;
                    if let ChunkWork::Callbacks(data, speed) = &work {
                        let result = world.try_tick_chunk_callbacks(route, data, || {
                            let _ = send.send(*speed);
                        });
                        match result {
                            Ok(true) => return Ok(ChunkWork::Running(*speed)),
                            Ok(false)
                            | Err(SchedulerError::StaleRegion { .. } | SchedulerError::Stopped) => {
                            }
                            Err(err) => return Err(err),
                        }
                    }
                    // A busy or retired region leaves the batch untouched. Route
                    // it again without advancing the scheduled queues a second time.
                    Ok(work)
                })
                .await?
        });

        // Empty batches and batches that need routing finish on the normal
        // collection path. Only callbacks that have started can run late.
        let speed = tokio::select! {
            biased;
            result = &mut collection => return Ok(result?),
            Ok(speed) = started => speed,
        };
        ticks
            .submit(
                Some(self),
                std::iter::once(TurnRoutes::Local(route)),
                deadline,
                move |turns| async move {
                    collection.await?;
                    turns[0].complete();
                    Ok(())
                },
            )
            .await?;
        Ok(ChunkWork::Running(speed))
    }

    // ASYNC: A slow block callback keeps its remaining fluid and random ticks.
    async fn tick_chunk_groups(
        self: &Arc<Self>,
        ticks: &mut RegionalTicks,
        deferred: &mut DeferredRegions,
        time: RegionTickTime,
        snapshot: Arc<TickSnapshot>,
    ) -> TickResult {
        let next = ticks.frames.len();
        let has_pending_spawner_ticks =
            !ticks.pending().spawners.is_empty() || !ticks.pending_lightning.is_empty();
        let work = if !has_pending_spawner_ticks
            && deferred.is_empty()
            && let Some(route) = self.regions().single_region()
        {
            self.collect_single_region(ticks, route, time.now + time.interval, snapshot)
                .await?
        } else {
            let skipped = deferred.clone();
            self.run_simulation(move |world| {
                world.collect_chunk_work(&skipped, has_pending_spawner_ticks, snapshot)
            })
            .await??
        };
        let (batches, speed, revision) = match work {
            ChunkWork::Weather(weather) => return self.finish_weather_and_spawning(weather).await,
            ChunkWork::Running(speed) => {
                return self.finish_chunk_groups(ticks, next, deferred, speed).await;
            }
            ChunkWork::Callbacks(data, speed) => {
                let revision = self.regions().revision();
                let callbacks = ChunkTick::regional(&data);
                let batches = match self
                    .regions()
                    .group_by_region(callbacks.clone().map(|tick| (tick.chunk(), tick)))
                {
                    Some(batches) => batches,
                    None => {
                        self.collect_region_batches(callbacks, |tick| Some(tick.chunk()), false)
                            .await?
                    }
                };
                (batches, speed, revision)
            }
        };
        let (routes, batches): (Vec<_>, Vec<_>) = batches
            .into_values()
            .map(|(route, work)| (TurnRoutes::Local(route), work))
            .unzip();
        let world = self.clone();
        ticks
            .submit(
                Some(self),
                routes.into_iter(),
                time.now + time.interval,
                move |turns| async move {
                    run_local(
                        &world,
                        &turns,
                        batches.into_iter().enumerate().collect(),
                        Vec::len,
                        move |world, batch, route| {
                            let regions = world.regions();
                            let scheduler = regions.scheduler(route)?;
                            Ok(scheduler
                                .owner()
                                .try_run(|_| {
                                    // A region can lose cells without changing its route.
                                    if regions.revision() != revision
                                        && !regions.covers_chunks(
                                            route,
                                            batch.iter().map(ChunkTick::chunk),
                                        )
                                    {
                                        return false;
                                    }
                                    ChunkTick::apply_batch(world, batch.iter().cloned());
                                    true
                                })?
                                .unwrap_or(false))
                        },
                        |_, batch| {
                            world.run_chunk_tick_batches(batch, ChunkTick::chunk, |world, batch| {
                                ChunkTick::apply_batch(world, batch.iter().cloned());
                            })
                        },
                    )
                    .await
                },
            )
            .await?;
        self.finish_chunk_groups(ticks, next, deferred, speed).await
    }

    async fn finish_chunk_groups(
        self: &Arc<Self>,
        ticks: &mut RegionalTicks,
        next: usize,
        deferred: &mut DeferredRegions,
        speed: i64,
    ) -> TickResult {
        let spawn_passives = crate::world::spawn_persistent(self);
        let _ = ticks.resume_late(
            next,
            self,
            deferred,
            NextPhase::Weather {
                random_tick_speed: speed,
                spawn_passives,
            },
        );
        let active = self.ticking_chunks(deferred);
        if deferred.is_empty()
            && ticks.pending().spawners.is_empty()
            && ticks.pending_lightning.is_empty()
        {
            return self.tick_weather_and_spawning(active, speed).await;
        }
        if let Some(spawners) = self.prepare_special_spawners(true) {
            ticks.pending().enqueue(spawners);
        }
        ticks.world = Arc::downgrade(self);
        self.tick_deferred_weather(active, speed, spawn_passives, &ticks.pending_lightning)
            .await
    }

    async fn tick_deferred_weather(
        self: &Arc<Self>,
        active: crate::world::TickingChunks,
        speed: i64,
        spawn_passives: bool,
        strikes: &PendingLightning,
    ) -> TickResult {
        let mut pending = Vec::new();
        let result = self
            .tick_late_chunks(active, speed, spawn_passives, &mut pending)
            .await;
        for pos in pending {
            strikes.push(pos);
        }
        result
    }

    // ASYNC: A late region must finish the remaining phases before its next tick.
    async fn finish_late_tick(
        self: &Arc<Self>,
        server: &Arc<Server>,
        mut deferred: DeferredRegions,
        phase: NextPhase,
        packet_tick: Option<(bool, Arc<TickSnapshot>)>,
        strikes: &PendingLightning,
        rides: RideStarts,
    ) -> TickResult {
        if !matches!(phase, NextPhase::Entities) {
            let active = self.ticking_chunks(&deferred);
            let (speed, spawn_passives) = if let NextPhase::Weather {
                random_tick_speed,
                spawn_passives,
            } = phase
            {
                (random_tick_speed, spawn_passives)
            } else {
                let Some((spawn_passives, snapshot)) = packet_tick else {
                    return Ok(());
                };
                let chunks = active.area.clone();
                let skipped = deferred.clone();
                let (ticks, speed) = self
                    .run_simulation(move |world| {
                        let speed = world.level_info.load().game_rules.random_tick_speed;
                        (
                            world
                                .level
                                .collect_regional_chunk_ticks(&chunks, speed, &skipped, snapshot),
                            speed,
                        )
                    })
                    .await?;
                self.request_tick_entities(&ticks);
                self.run_chunk_tick_batches(
                    ChunkTick::regional(&ticks),
                    ChunkTick::chunk,
                    |world, batch| ChunkTick::apply_batch(world, batch.iter().cloned()),
                )
                .await?;
                (speed, spawn_passives)
            };
            self.tick_deferred_weather(active, speed, spawn_passives, strikes)
                .await?;
            self.tick_block_events(&deferred).await?;
            let players = self.ticking_players(&deferred);
            self.tick_players(server, &players).await?;
        }
        self.drain_pending_portal_teleports().await?;
        self.flush_vehicle_drops();
        let players = self.ticking_players(&deferred);
        let rides = rides.finish(self, &players);
        let (_, active) = self.tick_entities(server, &players, &deferred).await?;
        self.record_vehicle_rides(rides);
        self.regions().refresh_routes(&mut deferred);
        self.tick_entity_tracking(server, &players, deferred)
            .await?;
        self.tick_block_entities(server, active).await?;
        self.flush_vehicle_drops();
        Ok(())
    }

    // If a merge has to wait for a callback, leave it pending. The other
    // regions can tick, and the next update will retry the merge.
    pub(super) fn try_maintain_regions(&self) -> Result<(), SchedulerError> {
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
        self.tick_chunk_groups(ticks, deferred, time, snapshot)
            .await?;
        self.tick_block_events(deferred).await?;
        self.encoded_chunk_cache.begin_tick(time);
        let _ = self
            .tick_player_groups(server, ticks, deferred, time, false)
            .await?;
        self.drain_pending_portal_teleports().await?;
        self.flush_vehicle_drops();
        self.try_maintain_regions()?;
        if self.level.chunk_save_hook.load().is_none() {
            self.attach_level_hooks();
        }
        let players = self.ticking_players(deferred);
        let selected = players.clone();
        let active = self.ticking_chunks(deferred);
        let skipped = deferred.clone();
        let server = server.clone();
        let planning = server.clone();
        let plan = self
            .run_simulation(move |world| {
                let tracking = world.entity_tracker.tracking_groups(&world)?;
                let mut entities = world.prepare_entity_ticks(&planning, &selected, active);
                entities.deferred = None;
                let mut plan = TickPlan {
                    regions: super::EntityRegions::get(&world, &entities)?,
                    entities: Arc::new(entities),
                    tracking,
                    server: planning,
                    ring: FxHashMap::default(),
                    first_turns: Vec::new(),
                };
                let groups = plan.groups(&world, &selected, &skipped)?;
                Some((Arc::new(plan), groups))
            })
            .await?;
        let mut rides = std::mem::take(&mut ticks.rides);
        let Some((plan, mut groups)) = plan else {
            // Commands and unbounded interactions need the ordered world path.
            ticks.reap(true).await?;

            let rides = rides.finish(self, &players);
            let (_, active) = self.tick_entities(&server, &players, deferred).await?;
            self.record_vehicle_rides(rides);
            self.tick_entity_tracking(&server, &players, deferred.clone())
                .await?;
            self.tick_block_entities(&server, active).await?;
            self.flush_vehicle_drops();
            return Ok(());
        };
        for work in groups
            .local
            .iter_mut()
            .filter_map(|(_, turn)| turn.pending.as_deref_mut())
            .chain(groups.shared.iter_mut().map(|(_, work)| work))
        {
            work.rides = rides.take_players(self, &work.players);
        }
        // Players who left this world have no entity batch here.
        self.record_vehicle_rides(rides.finish(self, &[]));
        let world = self.clone();
        let EntityTickGroups {
            routes,
            local,
            shared,
        } = groups;
        ticks
            .submit(
                Some(self),
                routes.into_iter(),
                time.now + time.interval,
                move |turns| plan.run(world, turns, local, shared),
            )
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        block::entities::BlockEntity, entity::ai::test_support, world::tests::set_test_ticket,
    };
    use pumpkin_data::dimension::Dimension;
    use pumpkin_nbt::compound::NbtCompound;
    use pumpkin_util::math::{position::BlockPos, vector2::Vector2};
    use pumpkin_world::chunk::ChunkData;
    use std::{sync::atomic::AtomicUsize, time::Duration};

    struct Counter {
        pos: BlockPos,
        calls: AtomicUsize,
        started: tokio::sync::Notify,
    }

    impl Counter {
        async fn wait_for(&self, expected: usize) {
            while self.calls.load(Ordering::Acquire) < expected {
                self.started.notified().await;
            }
            assert_eq!(self.calls.load(Ordering::Acquire), expected);
        }
    }

    impl BlockEntity for Counter {
        fn write_nbt(&self, _: &mut NbtCompound) {}
        fn from_nbt(_: &NbtCompound, pos: BlockPos) -> Self {
            Self {
                pos,
                calls: AtomicUsize::new(0),
                started: tokio::sync::Notify::new(),
            }
        }
        fn resource_location(&self) -> &'static str {
            "test:counter"
        }
        fn get_position(&self) -> BlockPos {
            self.pos
        }
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
        fn is_ticking(&self) -> bool {
            true
        }
        fn tick(&self, world: &Arc<World>) {
            let route = world
                .regions()
                .region_at(self.pos.chunk_position())
                .unwrap();
            assert!(RegionContext::current().unwrap().contains_route(route));
            self.calls.fetch_add(1, Ordering::Release);
            self.started.notify_one();
        }
    }

    struct ReplaceAtTick {
        entity: crate::entity::Entity,
        replacement: Arc<Counter>,
    }
    impl EntityBase for ReplaceAtTick {
        fn get_entity(&self) -> &crate::entity::Entity {
            &self.entity
        }
        fn get_living_entity(&self) -> Option<&crate::entity::living::LivingEntity> {
            None
        }
        fn cast_any(&self) -> &dyn std::any::Any {
            self
        }
        fn tick(&self, _: &dyn EntityBase, _: &Server) {
            let world = self.entity.world.load_full();
            world.remove_block_entity(&self.replacement.pos);
            world.add_block_entity(self.replacement.clone());
        }
    }

    #[test]
    fn equal_turns_split_across_workers_without_exceeding_the_job_limit() {
        let mut work = [(0, 1); 101];
        assert_eq!(super::uniform_job_size(&work, 4, |&n| n), Some(13));
        assert_eq!(super::uniform_job_size(&work, 4, |_| 32), Some(8));
        assert_eq!(super::uniform_job_size(&work, 4, |_| 300), Some(1));
        work[100].1 = 32;
        assert_eq!(super::uniform_job_size(&work, 4, |&n| n), None);
    }

    #[test]
    fn a_large_region_gets_its_own_job() {
        let mut work = [(0, 1), (1, 1), (2, 64), (3, 1), (4, 2)];
        let jobs = super::local_jobs(&mut work, 2, |&count| count);
        assert_eq!(
            jobs.iter().map(|job| job.len()).collect::<Vec<_>>(),
            [2, 1, 2]
        );
        assert_eq!(jobs[1][0].0, 2);
    }

    fn load_distant_chunks(world: &World) -> [Vector2<i32>; 2] {
        let chunks = [Vector2::new(0, 0), Vector2::new(256, 0)];
        for pos in chunks {
            world
                .level
                .loaded_chunks
                .insert(pos, ChunkData::empty_sync(pos.x, pos.y));
        }
        chunks
    }

    async fn local_entity_turn(
        world: &Arc<World>,
        server: &Arc<Server>,
        chunks: [Vector2<i32>; 2],
        players: &[Arc<Player>],
    ) -> Result<(Arc<TickPlan>, RegionRoute, LocalEntityTicks), Box<dyn std::error::Error>> {
        world.level.maintain_regions_for(chunks).await?;
        let entities = world.prepare_entity_ticks(server, players, chunks.into_iter().collect());
        let mut plan = TickPlan {
            regions: super::super::EntityRegions::get(world, &entities)
                .ok_or("Missing entity groups")?,
            entities: Arc::new(entities),
            tracking: world
                .entity_tracker
                .tracking_groups(world)
                .ok_or("Missing tracking groups")?,
            server: server.clone(),
            ring: FxHashMap::default(),
            first_turns: Vec::new(),
        };
        let mut groups = plan
            .groups(world, players, &DeferredRegions::default())
            .ok_or("Missing tick groups")?;
        let (index, turn) = groups.local.pop().ok_or("Missing local turn")?;
        Ok((Arc::new(plan), groups.routes[index][0], turn))
    }

    #[tokio::test]
    async fn a_changed_player_view_defers_tracking_without_ticking_entities_twice()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::{Entity, passive::cow::CowEntity};
        use pumpkin_data::entity::EntityType;
        use pumpkin_util::math::vector3::Vector3;

        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let chunks = load_distant_chunks(&world);
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Viewer")?;
        player.get_entity().set_pos(Vector3::new(8., 64., 8.));
        let cow = CowEntity::new(Entity::new(
            world.clone(),
            Vector3::new(4., 64., 8.),
            &EntityType::COW,
        ));
        assert!(world.add_entity_silent(cow.clone()));
        let (plan, route, mut turn) =
            local_entity_turn(&world, &server, chunks, std::slice::from_ref(&player)).await?;

        let mut view = player.watched_section.load();
        view.center = chunks[1];
        player.watched_section.store(view);
        let velocity_dirty = &player.get_entity().velocity_dirty;
        velocity_dirty.store(true, Ordering::Relaxed);
        assert!(!turn.try_run(&world, &plan, route)?);
        assert!(velocity_dirty.load(Ordering::Relaxed));
        assert_eq!(cow.get_entity().tick_count.load(Ordering::Relaxed), 1);

        let pending = turn.into_pending_batch(&plan);
        pending.finish(world.clone(), plan, &[route]).await?;
        assert!(!velocity_dirty.load(Ordering::Relaxed));
        assert_eq!(cow.get_entity().tick_count.load(Ordering::Relaxed), 1);
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_leash_attached_after_planning_changes_the_first_mobs_turn()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::{DelayedLeash, Entity, passive::cow::CowEntity};
        use pumpkin_data::entity::EntityType;
        use pumpkin_util::math::vector3::Vector3;

        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let chunks = load_distant_chunks(&world);
        let cow = CowEntity::new(Entity::new(
            world.clone(),
            Vector3::new(4., 64., 8.),
            &EntityType::COW,
        ));
        assert!(world.add_entity_silent(cow.clone()));
        let (plan, route, mut turn) = local_entity_turn(&world, &server, chunks, &[]).await?;
        let owner = world.regions().owner(route)?;
        assert_eq!(
            plan.first_turns[turn.entity_group],
            Some(owner.completed_operations())
        );
        let knot = BlockPos::new(chunks[1].x * 16 + 4, 64, 8);
        owner
            .try_run(|_| {
                *cow.get_entity().delayed_leash.lock().unwrap() = Some(DelayedLeash::Knot(knot));
            })?
            .ok_or("Cow's region was busy")?;

        assert!(!turn.try_run(&world, &plan, route)?);
        assert_eq!(cow.get_entity().tick_count.load(Ordering::Relaxed), 0);
        turn.into_pending_batch(&plan)
            .finish(world.clone(), plan, &[route])
            .await?;
        assert_eq!(cow.get_entity().tick_count.load(Ordering::Relaxed), 1);
        server.shutdown().await;
        Ok(())
    }

    struct MoveOnPush(crate::entity::Entity);

    impl EntityBase for MoveOnPush {
        fn get_entity(&self) -> &crate::entity::Entity {
            &self.0
        }

        fn get_living_entity(&self) -> Option<&crate::entity::living::LivingEntity> {
            None
        }

        fn cast_any(&self) -> &dyn std::any::Any {
            self
        }

        fn is_pushable(&self) -> bool {
            true
        }

        fn push(&self, player: &dyn EntityBase) {
            player
                .get_entity()
                .set_pos(pumpkin_util::math::vector3::Vector3::new(4104., 64., 8.));
        }
    }

    #[tokio::test]
    async fn a_player_moving_after_the_push_retries_only_pickup()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_util::math::vector3::Vector3;

        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let chunks = load_distant_chunks(&world);
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Walker")?;
        player.get_entity().set_pos(Vector3::new(8., 64., 8.));
        assert!(
            world.add_entity_silent(Arc::new(MoveOnPush(crate::entity::Entity::new(
                world.clone(),
                Vector3::new(8.1, 64., 8.),
                &pumpkin_data::entity::EntityType::COW,
            ))))
        );
        world.level.maintain_regions_for(chunks).await?;
        let route = world.regions().region_at(chunks[0]).unwrap();
        let destination = world.regions().region_at(chunks[1]).unwrap();
        let owner = world.regions().owner(route)?;
        let mut turn = LocalPlayerTick {
            players: vec![player.clone()],
            ..LocalPlayerTick::default()
        };
        let before = player.tick_counter.load(Ordering::Relaxed);
        turn.push = true;
        let done = owner
            .try_run(|context| {
                turn.ticked = world.try_tick_player(&server, &player, route);
                assert!(turn.ticked);
                world.try_player_interactions(context, &player, &mut turn.push, &|_, _| {
                    panic!("pickup ran before the new region was acquired")
                })
            })?
            .ok_or("Player's region was busy")??;
        assert!(!done);
        assert!(!turn.push);
        assert_eq!(player.get_entity().chunk_pos.load(), chunks[1]);
        world.maintain_regions().await?;
        let held = world
            .regions()
            .owner(destination)?
            .begin(destination)
            .await?;
        let mut finish = std::pin::pin!(turn.finish(&world, &server));
        assert!(futures::poll!(&mut finish).is_pending());
        drop(held);
        tokio::time::timeout(Duration::from_secs(5), finish).await??;
        assert_eq!(player.tick_counter.load(Ordering::Relaxed), before + 1);
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_new_leash_retries_only_the_entities_that_have_not_ticked()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::{DelayedLeash, Entity, passive::cow::CowEntity};
        use pumpkin_data::entity::EntityType;
        use pumpkin_util::math::vector3::Vector3;

        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let chunks = load_distant_chunks(&world);
        let cows = [4., 12.].map(|x| {
            let cow = CowEntity::new(Entity::new(
                world.clone(),
                Vector3::new(x, 64., 8.),
                &EntityType::COW,
            ));
            assert!(world.add_entity_silent(cow.clone()));
            cow
        });
        let (plan, route, mut turn) = local_entity_turn(&world, &server, chunks, &[]).await?;
        let held = world.regions().owner(route)?.begin(route).await?;
        assert!(!turn.try_run(&world, &plan, route)?);
        assert!(turn.pending.is_none());
        drop(held);

        // The leash now ties the second cow to a fence in another region.
        let knot = BlockPos::new(chunks[1].x * 16 + 4, 64, 8);
        *cows[1].get_entity().delayed_leash.lock().unwrap() = Some(DelayedLeash::Knot(knot));
        assert!(!turn.try_run(&world, &plan, route)?);
        let pending = turn.into_pending_batch(&plan);
        assert_eq!(pending.entities, [1]);
        assert_eq!(pending.tracking.len(), 1);
        pending.finish(world.clone(), plan, &[route]).await?;
        for cow in cows {
            assert_eq!(cow.get_entity().tick_count.load(Ordering::Relaxed), 1);
        }
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn block_entities_are_collected_after_the_entity_turn()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_data::entity::EntityType;
        use pumpkin_util::math::vector3::Vector3;
        for replace in [false, true] {
            let folder = tempfile::tempdir()?;
            let server = test_support::regional_server(&folder).await?;
            let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
            world.level_info.rcu(|info| {
                let mut info = (**info).clone();
                info.game_rules.spawn_mobs = false;
                info.game_rules.advance_weather = false;
                info
            });
            let key = Vector2::new(8, 8);
            world
                .level
                .loaded_chunks
                .insert(key, ChunkData::empty_sync(key.x, key.y));
            let pos = BlockPos::new(128, 64, 128);
            let old = Arc::new(Counter::from_nbt(&NbtCompound::new(), pos));
            let new = Arc::new(Counter::from_nbt(&NbtCompound::new(), pos));
            if replace {
                world.add_block_entity(old.clone());
            }
            // Include enough empty chunks to exercise the region's empty-map
            // check when the actor places the first block entity in the world.
            let chunks = (8..16).flat_map(|x| (8..16).map(move |z| Vector2::new(x, z)));
            world.forced_chunks.lock().unwrap().extend(chunks.clone());
            world.level.maintain_regions_for(chunks).await?;
            let data = world.level.get_entity_chunk(key).await;
            world.activate_entity_chunk(&data);
            let actor = Arc::new(ReplaceAtTick {
                entity: crate::entity::Entity::new(
                    world.clone(),
                    Vector3::new(134., 64., 134.),
                    &EntityType::ARMOR_STAND,
                ),
                replacement: new.clone(),
            });
            assert!(world.add_entity_silent(actor.clone()));
            let now = Instant::now();
            let time = Some(RegionTickTime {
                scheduled: now,
                now,
                interval: Duration::from_millis(500),
            });
            world.tick_at(&server, time).await?;
            world.finish_regional_ticks().await?;
            assert_eq!(actor.entity.tick_count.load(Ordering::Relaxed), 1);
            assert_eq!(old.calls.load(Ordering::Relaxed), 0);
            assert_eq!(new.calls.load(Ordering::Relaxed), 1);
            server.shutdown().await;
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn block_entities_in_a_chunk_loaded_after_planning_tick_once()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::{Entity, passive::cow::CowEntity};
        use pumpkin_data::entity::EntityType;
        use pumpkin_util::math::vector3::Vector3;

        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let [near, _] = load_distant_chunks(&world);
        let cow = CowEntity::new(Entity::new(
            world.clone(),
            Vector3::new(4., 64., 8.),
            &EntityType::COW,
        ));
        assert!(world.add_entity_silent(cow));
        for x in 1..=3 {
            let arriving = Vector2::new(x, 0);
            let (plan, route, mut turn) =
                local_entity_turn(&world, &server, [near, arriving], &[]).await?;
            let snapshot = plan.regions.block_entity_chunks(&world, &plan.entities);
            assert_eq!(snapshot.by_route[&route], [near]);

            set_test_ticket(&world, arriving, true);
            world.level.get_or_fetch_chunk(arriving, |_| ()).await;
            let pos = BlockPos::new(x * 16, 64, 0);
            let counter = Arc::new(Counter::from_nbt(&NbtCompound::new(), pos));
            world.add_block_entity(counter.clone());
            match x {
                1 => assert!(turn.try_run(&world, &plan, route)?),
                2 => {
                    turn.into_pending_batch(&plan)
                        .finish(world.clone(), plan, &[route])
                        .await?;
                }
                _ => {
                    // A worker already queued the original list before the load.
                    world
                        .run_block_entity_batches(
                            plan.entities.active_chunks.clone(),
                            snapshot.loaded.clone(),
                            snapshot.by_route[&route].clone(),
                        )
                        .await?;
                }
            }
            assert_eq!(counter.calls.load(Ordering::Acquire), 1);
        }
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_ring_piston_gets_a_turn_without_an_active_block_entity()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::block::entities::piston::PistonBlockEntity;
        use pumpkin_data::{Block, BlockDirection};

        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let [near, far] = load_distant_chunks(&world);
        let pos = BlockPos::new(24, 64, 8);
        let chunk = pos.chunk_position();
        world
            .level
            .insert_loaded_chunk(chunk, ChunkData::empty_sync(chunk.x, chunk.y));
        world.level.maintain_regions_for([near, far, chunk]).await?;
        test_support::load_entities(&world, chunk);
        world.level.get_tick_data(
            &mut TickData::default(),
            &std::iter::once(near).collect(),
            0,
        );

        let moving = Arc::new(PistonBlockEntity::new(
            pos,
            Block::STONE.default_state,
            BlockDirection::Up,
            true,
            false,
        ));
        world.add_block_entity(moving.clone());
        let (plan, route, mut turn) = local_entity_turn(&world, &server, [near, far], &[]).await?;
        assert!(turn.try_run(&world, &plan, route)?);
        assert_eq!(moving.current_progress.load(), 0.5);

        let (plan, route, turn) = local_entity_turn(&world, &server, [near, far], &[]).await?;
        turn.into_pending_batch(&plan)
            .finish(world.clone(), plan, &[route])
            .await?;
        assert_eq!(moving.current_progress.load(), 1.0);
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn late_turns_share_the_area_and_filter_new_loads_by_cell()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let [near, far] = load_distant_chunks(&world);
        world.level.maintain_regions_for([near, far]).await?;
        let arriving = Vector2::new(1, 0);
        let area = Arc::new((0..128).map(|x| Vector2::new(x, 0)).chain([far]).collect());
        *world.active_chunks.write().unwrap() = Arc::clone(&area);
        let slow = world
            .regions()
            .region_at(near)
            .ok_or("Missing near region")?;
        let mut skipped = DeferredRegions::default();
        let only_slow = world
            .regions()
            .defer_regions(&mut skipped, &std::iter::once(slow).collect());
        let ready = world.ticking_chunks(&skipped);
        let late = world.ticking_chunks(&only_slow);
        assert!(Arc::ptr_eq(&ready.area, &late.area));
        assert_eq!(&*ready.loaded(&world.level), &[far]);
        assert_eq!(&*late.loaded(&world.level), &[near]);
        assert!(late.contains(arriving));
        assert!(!ready.contains(arriving));

        set_test_ticket(&world, arriving, true);
        world.level.get_or_fetch_chunk(arriving, |_| ()).await;
        let expected: Vec<_> = area
            .iter()
            .copied()
            .filter(|&pos| pos == near || pos == arriving)
            .collect();
        assert_eq!(&*late.loaded(&world.level), expected.as_slice());
        assert_eq!(&*ready.loaded(&world.level), &[far]);
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn an_unpublished_chunk_leaves_the_whole_batch_for_routing()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_data::{Block, fluid::Fluid};
        use pumpkin_world::tick::OrderedTick;

        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let [near, far] = load_distant_chunks(&world);
        world.level.maintain_regions_for([near]).await?;
        let route = world.regions().single_region().unwrap();
        let path = BlockPos::new(4, 64, 4);
        let water = BlockPos::new(far.x * 16, 64, 0);
        world
            .level
            .loaded_chunks
            .get(&near)
            .unwrap()
            .set_block_absolute_y(4, 64, 4, Block::DIRT_PATH.default_state.id);
        let mut data = TickData::default();
        data.block_ticks
            .push(OrderedTick::new(path, &Block::DIRT_PATH));
        data.fluid_ticks
            .push(OrderedTick::new(water, &Fluid::WATER));
        assert!(
            !world.try_tick_chunk_callbacks(route, &data, || panic!("unrouted batch started"))?
        );
        assert_eq!(world.get_block(&path).id, Block::DIRT_PATH.id);
        world
            .apply_chunk_ticks(data, &crate::world::TickingChunks::default())
            .await?;
        assert_eq!(world.get_block(&path).id, Block::DIRT.id);
        assert_ne!(world.regions().region_at(far).unwrap(), route);
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_busy_single_region_resumes_without_advancing_its_queues_twice()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_data::Block;
        use pumpkin_world::tick::TickPriority;

        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        world.level_info.rcu(|info| {
            let mut info = (**info).clone();
            info.game_rules.spawn_mobs = false;
            info.game_rules.random_tick_speed = 0;
            info
        });
        let chunk = Vector2::new(0, 0);
        let data = ChunkData::empty_sync(0, 0);
        let due = BlockPos::new(4, 64, 4);
        let later = BlockPos::new(8, 64, 4);
        for x in [4, 8] {
            data.set_block_absolute_y(x, 64, 4, Block::DIRT_PATH.default_state.id);
        }
        world.level.loaded_chunks.insert(chunk, data.clone());
        world.level.maintain_regions_for([chunk]).await?;
        *world.active_chunks.write().unwrap() = Arc::new(std::iter::once(chunk).collect());
        let entities = world.level.get_entity_chunk(chunk).await;
        world.activate_entity_chunk(&entities);
        world.schedule_block_tick(&Block::DIRT_PATH, due, 0, TickPriority::Normal);
        world.schedule_block_tick(&Block::DIRT_PATH, later, 2, TickPriority::Normal);

        // The region became busy after the world chose which chunks to tick.
        let route = world.regions().single_region().unwrap();
        let owner = world.regions().owner(route)?;
        let held = owner.begin(route).await?;
        let now = Instant::now();
        let time = RegionTickTime {
            now,
            scheduled: now,
            interval: Duration::from_millis(1),
        };
        let snapshot = world.level.begin_regional_chunk_tick();
        let mut deferred = DeferredRegions::default();
        let mut ticks = world.regional_ticks.lock().await;
        tokio::time::timeout(
            Duration::from_secs(3),
            world.tick_chunk_groups(&mut ticks, &mut deferred, time, snapshot),
        )
        .await??;
        assert!(deferred.contains(route));
        assert_eq!(world.get_block(&due).id, Block::DIRT_PATH.id);
        assert_eq!(data.inhabited_time.load(Ordering::Relaxed), 0);
        drop(held);
        tokio::time::timeout(Duration::from_secs(3), ticks.reap(true)).await??;
        assert_eq!(world.get_block(&due).id, Block::DIRT.id);
        assert!(world.is_block_tick_scheduled(&later, &Block::DIRT_PATH));
        assert_eq!(data.inhabited_time.load(Ordering::Relaxed), 1);

        let snapshot = world.level.begin_regional_chunk_tick();
        let deadline = Instant::now() + Duration::from_secs(3);
        let work = world
            .collect_single_region(&mut ticks, route, deadline, snapshot)
            .await?;
        assert!(matches!(work, ChunkWork::Running(0)));
        assert_eq!(world.get_block(&later).id, Block::DIRT.id);
        drop(ticks);
        server.shutdown().await;
        Ok(())
    }

    async fn load_chunks_with_tick_counters(
        world: &Arc<World>,
        chunks: [Vector2<i32>; 2],
    ) -> Result<[Arc<Counter>; 2], SchedulerError> {
        let counters = chunks.map(|chunk| {
            world
                .level
                .loaded_chunks
                .insert(chunk, ChunkData::empty_sync(chunk.x, chunk.y));
            let pos = BlockPos::new(chunk.x * 16, 64, chunk.y * 16);
            let counter = Arc::new(Counter::from_nbt(&NbtCompound::new(), pos));
            world.add_block_entity(counter.clone());
            counter
        });
        world.forced_chunks.lock().unwrap().extend(chunks);
        world.level.maintain_regions_for(chunks).await?;
        // Finish loading entities before the test holds either region across a tick.
        for chunk in chunks {
            let data = world.level.get_entity_chunk(chunk).await;
            world.activate_entity_chunk(&data);
        }
        Ok(counters)
    }

    async fn hold_chunk_batch(
        world: &Arc<World>,
        slow: RegionRoute,
        fast: RegionRoute,
    ) -> Result<tokio::sync::oneshot::Sender<()>, RegionAccessError> {
        // Hold a chunk batch past the deadline without relying on worker timing.
        let (send, receive) = tokio::sync::oneshot::channel();
        let mut deferred = DeferredRegions::default();
        let mut ticks = world.regional_ticks.lock().await;
        ticks
            .submit(
                Some(world),
                std::iter::once(vec![slow]),
                Instant::now(),
                |turns| async move {
                    receive.await.unwrap();
                    turns[0].complete();
                    Ok(())
                },
            )
            .await?;
        let _ = ticks.resume_late(
            0,
            world,
            &mut deferred,
            NextPhase::Weather {
                random_tick_speed: 0,
                spawn_passives: false,
            },
        );
        assert!(deferred.contains(slow));
        assert!(!deferred.contains(fast));
        Ok(send)
    }

    #[tokio::test]
    async fn plugin_load_and_tick_boundaries_wait_for_outstanding_regions()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let chunks = [Vector2::new(8, 8), Vector2::new(264, 8)];
        let counters = load_chunks_with_tick_counters(&world, chunks).await?;
        let [slow, fast] = chunks.map(|pos| world.regions().region_at(pos).unwrap());
        let release = hold_chunk_batch(&world, slow, fast).await?;
        let mut load = std::pin::pin!(server.plugin_manager.load_test_plugin(&server));
        let wait = Duration::from_millis(100);
        assert!(tokio::time::timeout(wait, &mut load).await.is_err());
        assert!(server.plugin_manager.has_loaded_plugins());
        release.send(()).unwrap();
        load.await?;

        let release = hold_chunk_batch(&world, slow, fast).await?;
        let now = Instant::now();
        let time = RegionTickTime {
            scheduled: now,
            now,
            interval: Duration::from_millis(5),
        };
        let mut tick = std::pin::pin!(world.tick_at(&server, Some(time)));
        assert!(tokio::time::timeout(wait, &mut tick).await.is_err());
        release.send(()).unwrap();
        tick.await?;
        // A plugin must observe both ticks even if the regional clock is not due.
        let before = counters[1].calls.load(Ordering::Acquire);
        world.tick_at(&server, Some(time)).await?;
        assert_eq!(counters[1].calls.load(Ordering::Acquire), before + 1);
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_late_chunk_batch_finishes_the_rest_of_its_tick_once()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        world.level_info.rcu(|info| {
            let mut info = (**info).clone();
            info.game_rules.spawn_mobs = false;
            info.game_rules.advance_weather = false;
            info
        });
        let chunks = [Vector2::new(8, 8), Vector2::new(264, 8)];
        let counters = load_chunks_with_tick_counters(&world, chunks).await?;
        world.tick(&server).await?;
        let slow = world.regions().region_at(chunks[0]).unwrap();
        let fast = world.regions().region_at(chunks[1]).unwrap();
        world.level_info.rcu(|info| {
            let mut info = (**info).clone();
            info.game_rules.spawn_mobs = true;
            info.game_rules.spawn_patrols = true;
            info.game_rules.spawn_monsters = true;
            info.difficulty = pumpkin_util::Difficulty::Normal;
            info
        });
        assert!(world.patrol_spawner.is_due());
        let start = Instant::now();
        for round in 1..=3 {
            let send = hold_chunk_batch(&world, slow, fast).await?;
            let held = world.regions().owner(slow)?.begin(slow).await?;
            let now = start + Duration::from_millis(50 * round as u64);
            world
                .tick_at(
                    &server,
                    Some(RegionTickTime {
                        scheduled: now,
                        now,
                        interval: Duration::from_millis(50),
                    }),
                )
                .await?;
            tokio::time::timeout(Duration::from_secs(3), counters[1].wait_for(round + 1)).await?;
            assert_eq!(counters[0].calls.load(Ordering::Acquire), round);
            if round == 1 {
                assert!(world.patrol_spawner.is_due());
            }
            drop(held);
            send.send(()).unwrap();
            world.finish_regional_ticks().await?;
            assert!(!world.patrol_spawner.is_due());
            for counter in &counters {
                assert_eq!(counter.calls.load(Ordering::Acquire), round + 1);
            }
        }
        // Both regions missed the same deadline. The first one can finish its
        // tick even though the second callback is still waiting.
        let (first, wait_first) = tokio::sync::oneshot::channel();
        let (second, wait_second) = tokio::sync::oneshot::channel();
        let mut ticks = world.regional_ticks.lock().await;
        ticks
            .submit(
                Some(&world),
                [vec![slow], vec![fast]].into_iter(),
                Instant::now(),
                |turns| async move {
                    wait_first.await.unwrap();
                    turns[0].complete();
                    wait_second.await.unwrap();
                    turns[1].complete();
                    Ok(())
                },
            )
            .await?;
        let _ = ticks.resume_late(
            0,
            &world,
            &mut DeferredRegions::default(),
            NextPhase::Weather {
                random_tick_speed: 0,
                spawn_passives: false,
            },
        );
        drop(ticks);
        first.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(3), counters[0].wait_for(5)).await?;
        assert_eq!(counters[1].calls.load(Ordering::Acquire), 4);
        second.send(()).unwrap();
        world.finish_regional_ticks().await?;
        assert_eq!(counters[1].calls.load(Ordering::Acquire), 5);
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn following_a_camera_into_a_late_region_ticks_the_spectator_once()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_util::{GameMode, math::vector3::Vector3};
        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let chunks = load_distant_chunks(&world);
        let (spectator, _peer) = test_support::java_sound_recipient(&server, &world, "Watcher")?;
        let (target, _target_peer) = test_support::java_sound_recipient(&server, &world, "Target")?;
        spectator.get_entity().set_pos(Vector3::new(8., 64., 8.));
        target.get_entity().set_pos(Vector3::new(4104., 64., 8.));
        spectator.gamemode.store(GameMode::Spectator);
        spectator.set_client_loaded(true);
        target.set_client_loaded(true);
        spectator.set_camera_entity_id(target.entity_id());
        world.level.maintain_regions_for(chunks).await?;
        let fast = world.regions().region_at(chunks[0]).unwrap();
        let slow = world.regions().region_at(chunks[1]).unwrap();
        let send = hold_chunk_batch(&world, slow, fast).await?;
        let before = spectator.tick_counter.load(Ordering::Relaxed);
        world
            .tick_players(&server, std::slice::from_ref(&spectator))
            .await?;
        assert_eq!(spectator.get_entity().chunk_pos.load(), chunks[1]);
        send.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(5), world.finish_regional_ticks()).await??;
        assert_eq!(spectator.tick_counter.load(Ordering::Relaxed), before + 1);
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_late_move_keeps_exactly_one_player_tick() -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_data::packet::CURRENT_MC_VERSION;
        use pumpkin_protocol::{
            ClientPacket, MultiVersionJavaPacket, RawPacket, java::server::play::SPlayerPosition,
        };
        use pumpkin_util::math::vector3::Vector3;

        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let chunks = load_distant_chunks(&world);
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Moving")?;
        player.get_entity().set_pos(Vector3::new(8., 64., 8.));
        player.set_client_loaded(true);
        world.level.maintain_regions_for(chunks).await?;
        let target = world
            .regions()
            .region_at(chunks[1])
            .ok_or("Missing destination")?;
        let held = world.regions().owner(target)?.begin(target).await?;
        let before = player.tick_counter.load(Ordering::Relaxed);
        let mut data = Vec::new();
        SPlayerPosition {
            position: Vector3::new(4104., 64., 8.),
            collision: 0,
        }
        .write_packet_data(&mut data, &CURRENT_MC_VERSION)?;
        player.inbound_packets.push(RawPacket {
            id: SPlayerPosition::to_id(CURRENT_MC_VERSION),
            payload: data.into(),
        });
        let mut ticks = world.regional_ticks.lock().await;
        let mut deferred = DeferredRegions::default();
        let now = Instant::now();
        let time = RegionTickTime {
            scheduled: now,
            now,
            interval: Duration::from_millis(5),
        };
        let barrier = world
            .tick_player_groups(&server, &mut ticks, &mut deferred, time, true)
            .await?
            .ok_or("Packet did not miss its deadline")?;
        assert!(world.ticking_players(&deferred).is_empty());
        drop(held);
        tokio::time::timeout(Duration::from_secs(5), async {
            while player.get_entity().chunk_pos.load() != chunks[1] {
                tokio::task::yield_now().await;
            }
        })
        .await?;
        // Either side of the move, the regular turn must leave this player
        // for the continuation that is waiting on the packet barrier.
        assert!(world.ticking_players(&deferred).is_empty());
        let mut next_tick = DeferredRegions::default();
        ticks.defer_pending_players(&mut next_tick);
        assert!(world.ticking_players(&next_tick).is_empty());
        assert!(
            barrier
                .send((false, world.level.begin_regional_chunk_tick()))
                .is_ok()
        );
        tokio::time::timeout(Duration::from_secs(5), ticks.reap(true)).await??;
        assert_eq!(player.tick_counter.load(Ordering::Relaxed), before + 1);
        drop(ticks);
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_late_block_entity_does_not_stop_another_regions_next_tick()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        world.level_info.rcu(|info| {
            let mut info = (**info).clone();
            info.game_rules.spawn_mobs = false;
            info.game_rules.random_tick_speed = 0;
            info.game_rules.advance_weather = false;
            info
        });
        let chunks = [Vector2::new(8, 8), Vector2::new(264, 8)];
        let counters = load_chunks_with_tick_counters(&world, chunks).await?;
        world.tick(&server).await?;
        // Hold the region instead of blocking a callback. On a single worker,
        // a blocked callback would prevent the other region from ticking.
        let slow = world.regions().region_at(chunks[0]).unwrap();
        let held = world.regions().owner(slow)?.begin(slow).await?;
        let member = pumpkin_world::region::RegionMember::Entity(4001);
        let base = Instant::now();
        let pulse = |index| {
            let scheduled = base + Duration::from_millis(50 * index);
            RegionTickTime {
                scheduled,
                now: Instant::now().max(scheduled),
                interval: Duration::from_millis(50),
            }
        };
        tokio::time::timeout(Duration::from_secs(2), async {
            let mut ticks = world.regional_ticks.lock().await;
            world
                .tick_regions(
                    &server,
                    &mut ticks,
                    &mut DeferredRegions::default(),
                    pulse(0u64),
                    world.level.begin_regional_chunk_tick(),
                )
                .await?;
            assert!(ticks.running(&world).contains(&slow));
            drop(ticks);
            counters[1].wait_for(2).await;
            // Wait for the fast turn to release its reservation. The first
            // region is still held by the test.
            let fast = world.regions().region_at(chunks[1]).unwrap();
            while world
                .regional_ticks
                .lock()
                .await
                .running(&world)
                .contains(&fast)
            {
                tokio::task::yield_now().await;
            }
            world.regions().add_member(member, || chunks[0]);
            world.tick_at(&server, Some(pulse(1u64))).await?;
            assert_eq!(world.regions().published_region_for_member(member), None);
            counters[1].wait_for(3).await;
            Ok::<_, RegionAccessError>(())
        })
        .await??;
        assert_eq!(counters[0].calls.load(Ordering::Acquire), 1);
        let mut manual = std::pin::pin!(world.tick(&server));
        assert!(
            tokio::time::timeout(Duration::from_millis(5), &mut manual)
                .await
                .is_err()
        );
        drop(held);
        manual.await?;
        assert_eq!(
            world.regions().published_region_for_member(member),
            Some(slow)
        );
        assert_eq!(counters[0].calls.load(Ordering::Acquire), 3);
        assert_eq!(counters[1].calls.load(Ordering::Acquire), 4);
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn an_empty_dragon_arena_does_not_wait_for_distant_regions()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let world = server.create_world("arena".into(), Dimension::THE_END);
        assert!(world.dragon_fight.is_some());
        let chunks = load_distant_chunks(&world);
        world.level.maintain_regions_for(chunks).await?;
        let route = world.regions().region_at(chunks[1]).unwrap();
        let held = world.regions().owner(route)?.begin(route).await?;
        tokio::time::timeout(Duration::from_secs(5), world.finish_world_tick()).await??;
        drop(held);
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn pending_lightning_expires_in_ordinary_rain_while_a_region_is_busy()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let chunks = load_distant_chunks(&world);
        world.level.maintain_regions_for(chunks).await?;
        let route = world.regions().region_at(chunks[1]).unwrap();
        let held = world.regions().owner(route)?.begin(route).await?;
        let mut ticks = RegionalTicks {
            world: Arc::downgrade(&world),
            ..RegionalTicks::default()
        };
        ticks.pending_lightning.push(chunks[0]);
        world
            .update_weather(|weather| ((), weather.set_weather_parameters(0, 100, true, false)))?;
        tokio::time::timeout(Duration::from_secs(5), ticks.reap(false)).await??;
        assert!(ticks.is_idle());
        drop(held);
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn cancelling_a_drain_keeps_deferred_steps_until_their_owners_are_ready()
    -> Result<(), Box<dyn std::error::Error>> {
        use futures::FutureExt;
        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let chunks = load_distant_chunks(&world);
        world.level.maintain_regions_for(chunks).await?;
        let owner = world
            .regions()
            .owner(world.regions().region_at(chunks[1]).unwrap())?;
        let held = owner.begin(owner.route()).await?;
        let before = world.raids.lock().unwrap().tick_counter;
        let mut ticks = world.regional_ticks.lock().await;
        ticks.tick_raids(&world).await?;
        let step = world.prepare_special_spawners(true).unwrap();
        ticks.pending().enqueue(step);
        drop(ticks);
        assert!(world.save_for_unload().now_or_never().is_none());
        let mut ticks = world.regional_ticks.lock().await;
        assert!(!ticks.closed);
        assert_eq!(ticks.pending().spawners.len(), 1);
        assert_eq!(ticks.pending().raids, 1);
        drop(held);
        let (send, receive) = tokio::sync::oneshot::channel();
        ticks
            .submit(
                None,
                std::iter::once(Vec::new()),
                Instant::now(),
                |turns| async move {
                    receive.await.unwrap();
                    turns[0].complete();
                    Ok(())
                },
            )
            .await?;
        ticks.reap(false).await?;
        assert!(!ticks.frames.is_empty());
        assert!(!ticks.has_pending_gameplay());
        assert_eq!(world.raids.lock().unwrap().tick_counter, before + 1);
        send.send(()).unwrap();
        ticks.reap(true).await?;
        assert_eq!(world.raids.lock().unwrap().tick_counter, before + 1);
        drop(ticks);
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn pending_raids_survive_a_busy_region_without_blocking_replay()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let chunks = load_distant_chunks(&world);
        world.level.maintain_regions_for(chunks).await?;
        let owner = world
            .regions()
            .owner(world.regions().region_at(chunks[1]).unwrap())?;
        let held = owner.begin(owner.route()).await?;
        let mut ticks = RegionalTicks::default();
        let before = world.raids.lock().unwrap().tick_counter;
        tokio::time::timeout(Duration::from_secs(5), async {
            ticks.tick_raids(&world).await?;
            ticks.reap(false).await
        })
        .await??;
        assert!(!ticks.is_idle());
        assert_eq!(world.raids.lock().unwrap().tick_counter, before);
        drop(held);
        ticks.reap(false).await?;
        assert!(ticks.is_idle());
        assert_eq!(world.raids.lock().unwrap().tick_counter, before + 1);
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn an_unpublished_cell_keeps_its_events_without_waiting_for_another_region()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let [near, far] = load_distant_chunks(&world);
        world.level.maintain_regions_for([far]).await?;
        assert!(world.regions().region_at(near).is_none());
        let owner = world
            .regions()
            .owner(world.regions().region_at(far).unwrap())?;
        let held = owner.begin(owner.route()).await?;
        let unloaded = Vector2::new(512, 0);
        *world.active_chunks.write().unwrap() =
            Arc::new([near, far, unloaded].into_iter().collect());
        world.add_synced_block_event(BlockPos::new(8, 64, 8), &pumpkin_data::Block::STONE, 0, 0);
        world.add_synced_block_event(
            BlockPos::new(8192, 64, 8),
            &pumpkin_data::Block::STONE,
            0,
            0,
        );
        tokio::time::timeout(
            Duration::from_secs(5),
            world.tick_block_events(&DeferredRegions::default()),
        )
        .await??;
        assert_eq!(world.synced_block_event_queue.lock().unwrap().len(), 2);
        drop(held);
        world.level.maintain_regions_for([near]).await?;
        world.tick_block_events(&DeferredRegions::default()).await?;
        assert_eq!(world.synced_block_event_queue.lock().unwrap().len(), 1);
        world
            .level
            .loaded_chunks
            .insert(unloaded, ChunkData::empty_sync(unloaded.x, unloaded.y));
        world.level.maintain_regions_for([unloaded]).await?;
        world.tick_block_events(&DeferredRegions::default()).await?;
        assert!(world.synced_block_event_queue.lock().unwrap().is_empty());
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn shutdown_reports_a_late_failure_and_closes_storage() {
        let folder = tempfile::tempdir().unwrap();
        let server = test_support::regional_server(&folder).await.unwrap();
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let mut ticks = world.regional_ticks.lock().await;
        let (send, receive) = tokio::sync::oneshot::channel();
        ticks
            .submit(
                None,
                std::iter::once(Vec::new()),
                Instant::now(),
                |_| async move {
                    receive.await.unwrap();
                    Err(SchedulerError::Stopped.into())
                },
            )
            .await
            .unwrap();
        assert!(!ticks.is_idle());
        send.send(()).unwrap();
        drop(ticks);
        let error = world.shutdown().await.unwrap_err();
        assert!(error.contains("Regional tick failed"), "{error}");
        assert!(world.regional_ticks.lock().await.is_idle());
        assert!(world.regions().is_closed());
        server.shutdown().await;
    }
}
