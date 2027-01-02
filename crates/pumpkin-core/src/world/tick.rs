//! This module coordinates the work a world does on each server tick.
//!
//! Some parts of a tick affect the entire world. The time of day, for example,
//! advances once regardless of how many players are online or how far apart
//! they are. Other work, such as ticking a furnace, belongs to a particular
//! chunk. The distinction matters when one part of the world falls behind.
//!
//! # Order of a tick
//!
//! The world processes pending block updates and player input before updating
//! the environment and draining queued lighting work. A player who moves
//! during packet handling can change which chunks are active for this tick.
//!
//! Within a region, scheduled block ticks run first, followed by scheduled
//! fluid ticks and random ticks. One region can start ticking fluids while
//! another is still ticking blocks. After weather and spawning, each region
//! sends its block changes and runs pending block events. A repeater can
//! therefore retract a piston in the same tick that it turns off.
//!
//! Players tick before the other entities. Once the entities have moved, the
//! server updates which players can see them and ticks the block entities in
//! the active chunks. An entity can break or replace a block during its turn,
//! so the world looks up the block entities at this point.
//!
//! # Completing a tick
//!
//! On a normal server tick, [regional] keeps track of work that can finish
//! after the server moves on. A region that finishes late still has to run
//! the remaining phases of its tick. It must not advance the world clock
//! a second time.
//!
//! A caller that needs the whole tick to finish can use [`World::tick`].
//! Loaded plugins require every turn to finish before the next server tick.

mod entity;
mod players;
use super::{PlayerRegistry, entities::EntitySnapshot};
#[cfg(test)]
mod raid_packets;
mod regional;
mod scheduled;
mod selection;
pub(super) use entity::EntityRegions;
pub(super) use regional::RegionalTicks;
pub(super) use selection::EntitySelection;

use super::{
    TickingChunks, World, dragon_fight, entity_islands, order, pickup_body, tick_entity,
    tick_passengers, touch_entities,
};
use crate::{
    block::{OnScheduledTickArgs, RandomTickArgs, entities::BlockEntity},
    entity::EntityBase,
    server::{Server, tick_task::TickOrigin},
};
use pumpkin_data::{Block, entity::EntityType};
use pumpkin_util::{
    Difficulty,
    math::{position::BlockPos, vector2::Vector2},
};
use pumpkin_world::level::{RandomTickSample, TickData};
use pumpkin_world::region::{DeferredRegions, RegionTickTime};
use rayon::prelude::*;
use rustc_hash::FxHashSet;
use std::sync::{Arc, Mutex, OnceLock, atomic::Ordering::Relaxed};
use tracing::debug;

/// A plugin can start another batch while handling a scheduled update.
/// Each scope removes only its own pending entries, even on the same route.
#[derive(Default)]
pub(super) struct ChunkTickBatch {
    depth: usize,
    next_id: usize,
    pending: Vec<(usize, PendingBlocks)>,
}

type PendingBlocks = FxHashSet<(BlockPos, pumpkin_data::BlockId)>;

pub(super) struct ChunkTickScope<'a> {
    world: &'a World,
    route: Option<pumpkin_scheduler::RegionRoute>,
    id: usize,
}

impl<'a> ChunkTickScope<'a> {
    fn route() -> Option<pumpkin_scheduler::RegionRoute> {
        pumpkin_scheduler::RegionContext::current().map(|context| context.route())
    }

    pub(super) fn enter(
        world: &'a World,
        pending: FxHashSet<(BlockPos, pumpkin_data::BlockId)>,
    ) -> Self {
        let route = Self::route();
        let mut batch = world.chunk_tick_batches.entry(route).or_default();
        let id = batch.next_id;
        batch.next_id += 1;
        batch.depth += 1;
        if !pending.is_empty() {
            batch.pending.push((id, pending));
        }
        Self { world, route, id }
    }

    pub(super) fn is_active(world: &World) -> bool {
        let route = Self::route();
        world.chunk_tick_batches.contains_key(&route)
            || (route.is_some() && world.chunk_tick_batches.contains_key(&None))
    }

    pub(super) fn is_pending(world: &World, pos: BlockPos, block: &Block) -> bool {
        let pending = |route| {
            world.chunk_tick_batches.get(&route).is_some_and(|batch| {
                batch
                    .pending
                    .iter()
                    .rev()
                    .any(|(_, ticks)| ticks.contains(&(pos, block.id)))
            })
        };
        let Some(context) = pumpkin_scheduler::RegionContext::current() else {
            return pending(None);
        };
        // A nested run_at can switch routes or enter a region from a world tick.
        pending(Some(context.route()))
            || pending(None)
            || world
                .regions()
                .region_at(pos.chunk_position())
                .is_some_and(|route| {
                    route != context.route()
                        && context.contains_route(route)
                        && pending(Some(route))
                })
    }

    fn start_block_tick(&self, pos: BlockPos, block: &Block) {
        if let Some(mut batch) = self.world.chunk_tick_batches.get_mut(&self.route)
            && let Some((_, ticks)) = batch
                .pending
                .iter_mut()
                .rev()
                .find(|(id, _)| *id == self.id)
        {
            ticks.remove(&(pos, block.id));
        }
    }
}

impl Drop for ChunkTickScope<'_> {
    fn drop(&mut self) {
        self.world
            .chunk_tick_batches
            .remove_if_mut(&self.route, |_, batch| {
                batch.depth -= 1;
                if batch.depth == 0 {
                    return true;
                }
                batch.pending.retain(|(id, _)| *id != self.id);
                false
            });
    }
}

/// A block, fluid, or random tick selected for a chunk.
///
/// The position determines which region runs the callback. The callback
/// reads the block or fluid at that position when it runs, since an earlier
/// tick may have changed it.
#[derive(Clone)]
enum ChunkTick {
    Block(
        BlockPos,
        &'static Block,
        Option<pumpkin_world::tick::TickClaim>,
    ),
    Fluid(
        BlockPos,
        &'static pumpkin_data::fluid::Fluid,
        Option<pumpkin_world::tick::TickClaim>,
    ),
    FluidPhase(Vector2<i32>, Arc<pumpkin_world::level::FluidPhase>),
    Random(RandomTickSample),
}

impl ChunkTick {
    fn run_scheduled(world: &Arc<World>, ticks: &TickData, active: &TickingChunks) {
        Self::apply_batch(
            world,
            Self::iter(ticks).take(ticks.block_ticks.len() + ticks.fluid_ticks.len()),
        );
        if !ticks.block_ticks.is_empty() && ticks.fluid_ticks.is_empty() {
            let fluids = world.collect_tick_fluids(active);
            Self::apply_batch(world, Self::iter(&fluids));
        }
    }

    const fn chunk(&self) -> Vector2<i32> {
        match self {
            Self::Block(pos, ..) | Self::Fluid(pos, ..) => pos.chunk_position(),
            Self::FluidPhase(pos, _) => *pos,
            Self::Random(tick) => tick.position.chunk_position(),
        }
    }

    fn apply_batch(world: &Arc<World>, ticks: impl Iterator<Item = Self> + Clone) {
        // Block ticks precede fluid and random ticks. A repeater can ask
        // whether another block is still due while its own callback runs.
        let mut phase = None;
        let pending = ticks
            .clone()
            .map_while(|tick| match tick {
                Self::Block(pos, block, _) => Some((pos, block.id)),
                Self::FluidPhase(_, turn) => {
                    phase = Some(turn);
                    None
                }
                _ => None,
            })
            .collect();
        let scope = ChunkTickScope::enter(world, pending);
        let apply = || {
            let mut collected_fluids = FxHashSet::default();
            for tick in ticks {
                // A retry can group several original regions under one owner.
                if let Self::FluidPhase(pos, ref phase) = tick
                    && !collected_fluids.insert(phase.original_region(pos))
                {
                    continue;
                }
                Self::apply(world, &scope, tick);
            }
        };
        if let Some(phase) = phase {
            phase.run_callbacks(&world.level, apply);
        } else {
            apply();
        }
    }

    fn apply(world: &Arc<World>, scope: &ChunkTickScope<'_>, tick: Self) {
        match tick {
            Self::Block(pos, scheduled, claim) => {
                scope.start_block_tick(pos, scheduled);
                if claim.as_ref().is_some_and(|claim| !claim.start()) {
                    return;
                }
                let (block, state_id) = world.get_block_and_state_id(&pos);
                if block.id != scheduled.id {
                    return;
                }
                if let Some(pumpkin_block) = world.block_registry.get_pumpkin_block(block.id) {
                    pumpkin_block.on_scheduled_tick(OnScheduledTickArgs {
                        world,
                        block,
                        state_id,
                        position: &pos,
                    });
                }
            }
            Self::Fluid(pos, scheduled, claim) => {
                if claim.as_ref().is_some_and(|claim| !claim.start()) {
                    return;
                }
                let fluid = world.get_fluid(&pos);
                if fluid.id != scheduled.id {
                    return;
                }
                if let Some(pumpkin_fluid) = world.block_registry.get_pumpkin_fluid(fluid.id) {
                    pumpkin_fluid.on_scheduled_tick(world, fluid, &pos);
                }
            }
            Self::FluidPhase(pos, phase) => {
                let data = world.level.collect_region_fluids(&phase, pos);
                world.request_tick_entities(&data);
                for fluid in Self::iter(&data) {
                    Self::apply(world, scope, fluid);
                }
            }
            Self::Random(tick) => {
                let pos = tick.position;
                let (block, fluid) = match (tick.tick_block, tick.tick_fluid) {
                    (true, true) => {
                        let (block, state_id) = world.get_block_and_state_id(&pos);
                        (
                            Some((block, state_id)),
                            Some(pumpkin_data::fluid::Fluid::of_block_state(state_id)),
                        )
                    }
                    (true, false) => (Some(world.get_block_and_state_id(&pos)), None),
                    (false, true) => (None, Some(world.get_fluid(&pos))),
                    (false, false) => (None, None),
                };
                if let Some((block, state_id)) = block
                    && let Some(pumpkin_block) = world.block_registry.get_pumpkin_block(block.id)
                {
                    pumpkin_block.random_tick(RandomTickArgs {
                        world,
                        block,
                        state_id,
                        position: &pos,
                    });
                }
                if let Some(fluid) = fluid
                    && let Some(pumpkin_fluid) = world.block_registry.get_pumpkin_fluid(fluid.id)
                {
                    pumpkin_fluid.random_tick(fluid, world, &pos);
                }
            }
        }
    }

    fn regional(data: &TickData) -> impl Iterator<Item = Self> + Clone {
        Self::blocks(data)
            .chain(
                data.fluid_regions()
                    .map(|(pos, phase)| Self::FluidPhase(pos, phase)),
            )
            .chain(Self::fluids_and_random(data))
    }

    fn iter(data: &TickData) -> impl Iterator<Item = Self> + Clone {
        Self::blocks(data).chain(Self::fluids_and_random(data))
    }

    fn blocks(data: &TickData) -> impl Iterator<Item = Self> + Clone {
        data.block_ticks
            .iter()
            .enumerate()
            .map(|(index, tick)| Self::Block(tick.position, tick.value, data.block_claim(index)))
    }

    fn fluids_and_random(data: &TickData) -> impl Iterator<Item = Self> + Clone {
        let fluids =
            data.fluid_ticks.iter().enumerate().map(|(index, tick)| {
                Self::Fluid(tick.position, tick.value, data.fluid_claim(index))
            });
        let random = data.random_ticks.iter().copied().map(Self::Random);
        fluids.chain(random)
    }
}

struct EntityTimings {
    entity_count: usize,
    entities: std::time::Duration,
    tracking: std::time::Duration,
    block_entity_count: usize,
    block_entities: std::time::Duration,
}

/// The ordered list of entities selected for one world tick.
///
/// A world can gain or lose entities while a worker waits for a region.
/// Keep this list with every batch and retry so that an index continues
/// to refer to the same entity. The entity itself can still move, leave
/// the world, or be removed before its turn.
///
/// Indices passed to [`Self::entity`] refer to `tickable`. Each entry there
/// records an index into `entities` and the chunk used to select it.
struct EntityTicks {
    entities: Arc<EntitySnapshot>,
    tickable: Vec<(usize, Vector2<i32>)>,
    entity_count: usize,
    active_chunks: TickingChunks,
    islands: Option<entity_islands::Islands>,
    planned_high_visibility: bool,
    ordered_callbacks: bool,
    passive_writers: Vec<usize>,
    allow_islands: bool,
    ticking: OnceLock<FxHashSet<i32>>,
    // A switch to Peaceful after planning skips the mob's tick. Keep the
    // mob visible to other turns until the end of the phase.
    deferred: Option<Mutex<Vec<usize>>>,
    /// Start of the range reserved for this tick.
    ///
    /// Each entity gets a slice of that range so spawns and scheduled ticks
    /// retain list order even when workers finish in a different order.
    first_order: u64,
}

impl EntityTicks {
    fn ticking_ids(&self) -> &FxHashSet<i32> {
        self.ticking.get_or_init(|| {
            self.tickable
                .iter()
                .map(|(index, _)| self.entities[*index].get_entity().entity_id)
                .collect()
        })
    }

    fn take_deferred(&self) -> Vec<usize> {
        let Some(deferred) = &self.deferred else {
            return Vec::new();
        };
        let mut indices = std::mem::take(
            &mut *deferred
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        indices.sort_unstable();
        indices
    }

    fn order_spawns(&self, world: &World, includes: impl Fn(usize) -> bool) {
        world.order_tick_spawns(|order| {
            let Some(offset) = order.checked_sub(self.first_order) else {
                return false;
            };
            let index = offset / order::ORDERS_PER_ENTITY;
            index < self.tickable.len() as u64 && includes(index as usize)
        });
    }

    fn set_order(&self, index: usize) {
        order::set_entity_order(Some(
            self.first_order + index as u64 * order::ORDERS_PER_ENTITY,
        ));
    }

    fn entity(&self, index: usize) -> &Arc<dyn EntityBase> {
        &self.entities[self.tickable[index].0]
    }
}

/// Clears the current entity's ordering information when a worker leaves a batch.
///
/// Keep this guard on the worker that runs the callbacks. The same thread
/// may pick up an unrelated region as soon as the batch finishes.
struct EntityTickScope;

impl Drop for EntityTickScope {
    fn drop(&mut self) {
        order::set_entity_order(None);
        #[cfg(debug_assertions)]
        entity_islands::leave();
    }
}

fn has_player_passenger(base: &crate::entity::Entity) -> bool {
    let passengers = base
        .passengers
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    passengers.iter().any(|passenger| {
        passenger.get_player().is_some() || has_player_passenger(passenger.get_entity())
    })
}

/// Work that still needs access to players or entities after the clock and weather advance.
enum EnvironmentUpdate {
    Complete,
    TickRaids,
    SkipNight,
}

impl World {
    fn request_tick_entities(self: &Arc<Self>, data: &TickData) {
        for &pos in &data.chunks_waiting_for_entities {
            self.request_entity_chunk(pos);
        }
    }

    fn collect_tick_fluids(self: &Arc<Self>, active: &TickingChunks) -> TickData {
        let data = self.level.collect_chunk_fluids(
            &active.area,
            active
                .deferred
                .as_deref()
                .unwrap_or(&DeferredRegions::default()),
        );
        self.request_tick_entities(&data);
        data
    }

    /// Finish block callbacks before collecting fluids they may have scheduled.
    pub(super) async fn apply_chunk_ticks(
        self: &Arc<Self>,
        ticks: TickData,
        active: &TickingChunks,
    ) -> Result<(), super::region::RegionAccessError> {
        self.request_tick_entities(&ticks);
        let regional = self
            .server
            .upgrade()
            .is_some_and(|server| server.advanced_config.world.region_tick_scheduler);
        if regional {
            let mut ticks = ticks;
            if !ticks.block_ticks.is_empty() && ticks.fluid_ticks.is_empty() {
                self.run_chunk_tick_batches(
                    ChunkTick::iter(&ticks).take(ticks.block_ticks.len()),
                    ChunkTick::chunk,
                    |world, batch| ChunkTick::apply_batch(world, batch.iter().cloned()),
                )
                .await?;
                let active = active.clone();
                let mut fluids = self
                    .run_simulation(move |world| world.collect_tick_fluids(&active))
                    .await?;
                fluids.random_ticks = std::mem::take(&mut ticks.random_ticks);
                ticks = fluids;
            }
            return self
                .run_chunk_tick_batches(
                    ChunkTick::iter(&ticks),
                    ChunkTick::chunk,
                    |world, batch| {
                        ChunkTick::apply_batch(world, batch.iter().cloned());
                    },
                )
                .await;
        }

        // Keep the global priority order for scheduled blocks and fluids.
        let random = if ticks.block_ticks.is_empty() && ticks.fluid_ticks.is_empty() {
            ticks.random_ticks
        } else {
            let active = active.clone();
            self.run_simulation(move |world| {
                ChunkTick::run_scheduled(&world, &ticks, &active);
                ticks.random_ticks
            })
            .await?
        };
        self.run_chunk_tick_batches(
            random.into_iter().map(ChunkTick::Random),
            ChunkTick::chunk,
            |world, batch| {
                ChunkTick::apply_batch(world, batch.iter().cloned());
            },
        )
        .await
    }

    // ASYNC: Frozen player ticks must not overlap the last running gameplay tick.
    pub(crate) async fn finish_regional_ticks(
        &self,
    ) -> Result<(), super::region::RegionAccessError> {
        // A plugin callback that waits for its own tick would deadlock.
        if self
            .server
            .upgrade()
            .is_some_and(|server| server.plugin_manager.dispatching_callback())
        {
            if self.turn.try_lock().is_ok_and(|turn| {
                !turn.pending()
                    && self
                        .regional_ticks
                        .try_lock()
                        .is_ok_and(|ticks| ticks.is_idle())
            }) {
                return Ok(());
            }
            return Err(pumpkin_scheduler::SchedulerError::Backend(
                "A plugin callback cannot wait for a world tick to finish".into(),
            )
            .into());
        }
        pumpkin_world::region::RegionDirectory::check_can_drain()?;
        self.turn.lock().await.drain(self).await
    }

    /// Runs one world tick to completion.
    ///
    /// This waits for outstanding regional work before starting the tick.
    /// Use it for a manual tick or a sprint, where the next tick can start
    /// as soon as this call returns.
    ///
    /// # Errors
    ///
    /// Returns an error if the scheduler cannot run a phase or if a previous
    /// regional task failed.
    // ASYNC: Waits for region locks and CPU results between gameplay phases.
    pub async fn tick(
        self: &Arc<Self>,
        server: &Arc<Server>,
    ) -> Result<(), super::region::RegionAccessError> {
        self.tick_in_order(server, TickOrigin::Manual, Self::terrain_budget(None))
            .await
    }

    pub(crate) async fn tick_in_order(
        self: &Arc<Self>,
        server: &Arc<Server>,
        origin: TickOrigin,
        terrain_budget: std::time::Duration,
    ) -> Result<(), super::region::RegionAccessError> {
        let world = self.clone();
        let ticking = server.clone();
        self.ordered_tick(server, origin, async move {
            world.tick_with_budget(&ticking, None, terrain_budget).await
        })
        .await
    }

    pub(crate) async fn ordered_tick(
        &self,
        server: &Server,
        origin: TickOrigin,
        tick: impl Future<Output = Result<(), super::region::RegionAccessError>> + Send + 'static,
    ) -> Result<(), super::region::RegionAccessError> {
        server.check_tick_context()?;
        let mut turn = self.turn.lock().await;
        // During shutdown, an active server tick must still finish its remaining worlds.
        if matches!(origin, TickOrigin::Manual) && server.tick_tasks.is_closed() {
            return Err(pumpkin_scheduler::SchedulerError::Stopped.into());
        }
        turn.finish().await?;
        if self.regions().is_closed() {
            return Ok(());
        }
        turn.start(server, std::time::Instant::now(), tick);
        turn.finish().await
    }

    pub(crate) fn terrain_budget(time: Option<RegionTickTime>) -> std::time::Duration {
        time.map_or(std::time::Duration::from_millis(12), |t| t.interval / 4)
    }

    // ASYNC: Wait for eligible regions to finish or reach the server tick deadline.
    pub(crate) async fn tick_at(
        self: &Arc<Self>,
        server: &Arc<Server>,
        time: Option<RegionTickTime>,
    ) -> Result<(), super::region::RegionAccessError> {
        self.tick_with_budget(server, time, Self::terrain_budget(time))
            .await
    }

    async fn tick_with_budget(
        self: &Arc<Self>,
        server: &Arc<Server>,
        time: Option<RegionTickTime>,
        encode_budget: std::time::Duration,
    ) -> Result<(), super::region::RegionAccessError> {
        if self.regions().is_closed() {
            return Ok(());
        }
        let start = std::time::Instant::now();
        let mut ticks = self.regional_ticks.lock().await;
        if ticks.closed {
            return Ok(());
        }
        let independent = time.filter(|_| Self::independent_ticks(server));
        let mut deferred = ticks.begin_tick(self, independent).await?;
        if self.has_pending_block_updates() {
            self.flush_tick_blocks_except(&deferred).await?;
            self.scan_tick_pois(&deferred).await?;
        }
        let t_packets = std::time::Instant::now();
        let packets = if let Some(time) = independent {
            self.tick_player_groups(server, &mut ticks, &mut deferred, time, true)
                .await?
        } else {
            self.encoded_chunk_cache.clear();
            self.process_packets_except(server, &deferred).await?;
            None
        };
        let packet_elapsed = t_packets.elapsed();
        self.tick_world_environment(&deferred, independent.map(|_| &mut *ticks))
            .await?;
        let level = self.level.clone();
        if !level.light_engine.queues_empty() {
            server
                .simulation_executor
                .run_single_threaded(move || level.light_engine.drain_queued(&level))
                .await?;
        }
        if let Some(time) = independent {
            let snapshot = self.level.begin_regional_chunk_tick();
            if let Some(ready) = packets {
                let _ = ready.send((super::spawn_persistent(self), snapshot.clone()));
            }
            self.tick_regions(server, &mut ticks, &mut deferred, time, snapshot)
                .await?;
            self.finish_world_tick().await?;
            if ticks.is_idle() {
                self.try_maintain_regions()?;
            }
            return Ok(());
        }
        let t_chunks = std::time::Instant::now();
        self.tick_ready_chunks(&deferred).await?;
        let chunk_elapsed = t_chunks.elapsed();
        self.tick_block_events(&deferred).await?;

        let players = self.ticking_players(&deferred);
        let player_count = players.len();

        let t_players = std::time::Instant::now();
        self.tick_players(
            server,
            &players,
            time.is_some() || server.tick_rate_manager.runs_normally(),
            Some(t_players + encode_budget),
        )
        .await?;
        let player_elapsed = t_players.elapsed();

        self.drain_pending_portal_teleports().await?;
        let phases = self
            .tick_entity_phases(server, players, self.ticking_chunks(&deferred))
            .await?;

        self.finish_world_tick().await?;
        self.maintain_regions().await?;
        let total_elapsed = start.elapsed();

        if total_elapsed.as_millis() > 50 {
            debug!(
                "Slow Tick [{}ms]: Packets: {:?} | Chunks: {:?} | Players({}): {:?} | Entities({}): {:?} | Tracking: {:?} | Block Entities({}): {:?}",
                total_elapsed.as_millis(),
                packet_elapsed,
                chunk_elapsed,
                player_count,
                player_elapsed,
                phases.entity_count,
                phases.entities,
                phases.tracking,
                phases.block_entity_count,
                phases.block_entities,
            );
        }
        Ok(())
    }

    pub(super) fn ticking_players(&self, deferred: &DeferredRegions) -> Arc<PlayerRegistry> {
        let mut players = self.players.load_full();
        if !deferred.is_empty() || players.iter().any(|player| player.client.spawn_pending()) {
            Arc::make_mut(&mut players).retain(|player| {
                !player.client.spawn_pending()
                    && !deferred
                        .contains_player(player.entity_id(), player.get_entity().chunk_pos.load())
            });
        }
        players
    }

    pub(super) fn ticking_chunks(&self, deferred: &DeferredRegions) -> TickingChunks {
        TickingChunks {
            area: self
                .active_chunks
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone(),
            deferred: (!deferred.is_empty()).then(|| Arc::new(deferred.clone())),
            entities: None,
        }
    }

    // ASYNC: The final network flush also needs region access to read block entity data.
    pub(crate) async fn flush_tick_blocks(
        self: &Arc<Self>,
    ) -> Result<(), super::region::RegionAccessError> {
        self.flush_tick_blocks_except(&DeferredRegions::default())
            .await
    }

    // A late event can acquire its region while a final flush waits. Both
    // must see the queued state until one of them owns the region and sends it.
    fn pending_tick_blocks(
        &self,
        deferred: &DeferredRegions,
    ) -> Vec<(BlockPos, pumpkin_data::BlockStateId)> {
        self.unsent_block_changes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|(pos, _)| !deferred.contains_chunk(pos.chunk_position()))
            .map(|(&pos, &state)| (pos, state))
            .collect()
    }

    fn take_tick_blocks(&self, changes: &mut Vec<(BlockPos, pumpkin_data::BlockStateId)>) {
        let mut queue = self
            .unsent_block_changes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        changes.retain_mut(|(pos, state)| {
            let Some(current) = queue.remove(pos) else {
                return false;
            };
            *state = current;
            true
        });
    }

    async fn flush_tick_blocks_except(
        self: &Arc<Self>,
        deferred: &DeferredRegions,
    ) -> Result<(), super::region::RegionAccessError> {
        let mut changes = self.pending_tick_blocks(deferred);
        if changes.is_empty() {
            return Ok(());
        }
        if self
            .server
            .upgrade()
            .is_none_or(|server| !server.advanced_config.world.region_tick_scheduler)
        {
            return self
                .run_shared_gameplay(move |world| {
                    world.take_tick_blocks(&mut changes);
                    world.send_block_updates(changes);
                })
                .await;
        }
        self.run_simulation(move |world| {
            let mut groups = rustc_hash::FxHashMap::default();
            let mut waiting = Vec::new();
            for (pos, state) in changes {
                let chunk = pos.chunk_position();
                if let Some(route) = world.regions().region_at(chunk) {
                    groups
                        .entry(route)
                        .or_insert_with(Vec::new)
                        .push((pos, state));
                } else {
                    waiting.push((pos, state));
                }
            }
            let (busy, result) = world.run_ready_chunk_batches(
                groups.into_iter().collect(),
                &|(pos, _)| Some(pos.chunk_position()),
                &|world, mut updates| {
                    world.take_tick_blocks(&mut updates);
                    world.send_block_updates(updates);
                    0
                },
            );
            waiting.extend(busy.into_iter().flat_map(|(_, items)| items));
            waiting.retain(|(pos, _)| !world.level.is_chunk_loaded(&pos.chunk_position()));
            if !waiting.is_empty() {
                let mut queue = world
                    .unsent_block_changes
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                for (pos, state) in waiting {
                    if queue.get(&pos) == Some(&state) {
                        queue.remove(&pos);
                    }
                }
            }
            result
        })
        .await?
    }

    // ASYNC: Send the block changes first so clients see the new block before its event.
    async fn tick_block_events(
        self: &Arc<Self>,
        deferred: &DeferredRegions,
    ) -> Result<(), super::region::RegionAccessError> {
        self.flush_tick_blocks_except(deferred).await?;
        if self
            .synced_block_event_queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty()
        {
            return Ok(());
        }
        self.dispatch_block_events(&self.ticking_chunks(deferred))
            .await
    }

    async fn dispatch_block_events(
        self: &Arc<Self>,
        active: &TickingChunks,
    ) -> Result<(), super::region::RegionAccessError> {
        let mut waiting = FxHashSet::default();
        loop {
            let events = self.ready_block_events(active, &waiting);
            if events.is_empty() {
                return Ok(());
            }
            // Handlers can add events for this tick. A chunk that still needs
            // a region must wait for the next tick instead of retrying here.
            let pending = self
                .run_chunk_updates(
                    events,
                    |event| event.pos.chunk_position(),
                    Self::apply_block_events,
                )
                .await?;
            waiting.extend(pending);
        }
    }

    // ASYNC: Scan newly loaded chunks before a packet can query their points of interest.
    async fn scan_tick_pois(
        self: &Arc<Self>,
        deferred: &DeferredRegions,
    ) -> Result<(), super::region::RegionAccessError> {
        let pending = self
            .run_chunk_updates(
                self.take_poi_chunks(deferred),
                |(pos, _)| *pos,
                |world, chunks| world.scan_poi_chunks(chunks),
            )
            .await?;
        for (pos, chunk) in pending {
            self.pending_poi_scans.push((pos, Arc::downgrade(&chunk)));
        }
        Ok(())
    }

    // Entities can replace block entities, so even late turns must tick them in this order.
    async fn tick_entity_phases(
        self: &Arc<Self>,
        server: &Arc<Server>,
        players: Arc<PlayerRegistry>,
        active: TickingChunks,
    ) -> Result<EntityTimings, super::region::RegionAccessError> {
        let start = std::time::Instant::now();
        let (entity_count, active) = self.tick_entities(server, players.clone(), active).await?;
        let entities = start.elapsed();
        let start = std::time::Instant::now();
        self.tick_entity_tracking(server, players, &active).await?;
        let tracking = start.elapsed();
        let start = std::time::Instant::now();
        let block_entity_count = self.tick_block_entities(server, active).await?;
        Ok(EntityTimings {
            entity_count,
            entities,
            tracking,
            block_entity_count,
            block_entities: start.elapsed(),
        })
    }

    // ASYNC: Busy regions and player pairing may need to wait for other regions.
    async fn tick_entity_tracking(
        self: &Arc<Self>,
        server: &Server,
        players: Arc<PlayerRegistry>,
        active: &TickingChunks,
    ) -> Result<(), super::region::RegionAccessError> {
        let regional = server.advanced_config.world.region_tick_scheduler
            && !entity_islands::plugins_observe_entity_ticks(&server.plugin_manager);
        let batches = if regional {
            let active = active.clone();
            let players = players.clone();
            self.run_simulation(move |world| {
                world
                    .entity_tracker
                    .update_regions(&world, &active, &players)
            })
            .await??
        } else {
            None
        };
        let Some(batches) = batches else {
            let active = active.clone();
            return self
                .run_shared_gameplay(move |world| {
                    super::entity_tracker::TrackingBatch::apply_all(&world, &players, &active);
                })
                .await;
        };
        self.apply_tracking_batches(batches).await
    }

    async fn apply_tracking_batches(
        self: &Arc<Self>,
        batches: Vec<super::entity_tracker::TrackingBatch>,
    ) -> Result<(), super::region::RegionAccessError> {
        use super::entity_tracker::TrackingBatch;
        if batches.is_empty() {
            return Ok(());
        }
        let routes = batches
            .iter()
            .map(|batch| batch.routes(self))
            .collect::<Option<Vec<_>>>();
        let Some(routes) = routes else {
            return self
                .run_shared_gameplay(move |world| TrackingBatch::apply(&world, batches))
                .await;
        };
        let pending = self
            .run_region_groups(
                routes.into_iter().zip(batches).collect(),
                |world, context, batches| {
                    if batches.iter().any(|batch| {
                        batch.routes(world).is_none_or(|routes| {
                            routes.iter().any(|&route| !context.contains_route(route))
                        })
                    }) {
                        return Ok(batches);
                    }
                    TrackingBatch::apply(world, batches);
                    Ok(Vec::new())
                },
            )
            .await?;
        if !pending.is_empty() {
            self.run_shared_gameplay(move |world| TrackingBatch::apply(&world, pending))
                .await?;
        }
        Ok(())
    }

    // ASYNC: Activating a chunk can spawn entities. Reserve only the regions that changed.
    async fn tick_world_environment(
        self: &Arc<Self>,
        deferred: &DeferredRegions,
        independent: Option<&mut RegionalTicks>,
    ) -> Result<(), super::region::RegionAccessError> {
        enum EnvironmentTick {
            Activate(super::ActiveChunkChanges),
            Advanced(EnvironmentUpdate),
        }

        let result = self
            .run_simulation(|world| {
                let changes = world.collect_active_chunk_changes();
                if changes.loaded_for_poi.is_empty()
                    && changes.migrations.is_empty()
                    && changes.pending_generation.is_empty()
                {
                    EnvironmentTick::Advanced(world.advance_world(changes))
                } else {
                    EnvironmentTick::Activate(changes)
                }
            })
            .await?;
        let update = match result {
            EnvironmentTick::Advanced(result) => result,
            EnvironmentTick::Activate(mut changes) => {
                self.activate_chunks(&mut changes, deferred).await?;
                self.run_simulation(move |world| world.advance_world(changes))
                    .await?
            }
        };
        match (&update, independent) {
            (EnvironmentUpdate::Complete, _) => return Ok(()),
            (EnvironmentUpdate::TickRaids, Some(ticks)) => {
                return ticks.tick_raids(self).await;
            }
            _ => {}
        }
        self.run_shared_gameplay(move |world| {
            let _scope = ChunkTickScope::enter(&world, FxHashSet::default());
            if matches!(update, EnvironmentUpdate::SkipNight) {
                world.skip_night_if_ready();
            }
            world.tick_raids();
        })
        .await?;
        Ok(())
    }

    // ASYNC: Each group waits only for its own region. Keep work for chunks
    // that finished loading after the world published the region map.
    pub(super) async fn activate_chunks(
        self: &Arc<Self>,
        changes: &mut super::ActiveChunkChanges,
        deferred: &DeferredRegions,
    ) -> Result<(), super::region::RegionAccessError> {
        let loaded = std::mem::take(&mut changes.loaded_for_poi)
            .into_iter()
            .filter(|pos| self.level.is_chunk_loaded(pos))
            .filter(|pos| {
                if deferred.contains_chunk(*pos) {
                    self.pending_activation.push(*pos);
                    return false;
                }
                true
            })
            .collect();
        let pending = self
            .run_chunk_updates(
                loaded,
                |pos| *pos,
                |world, chunks| {
                    let _scope = ChunkTickScope::enter(world, FxHashSet::default());
                    for pos in chunks {
                        world.index_test_instance_pois(pos);
                        world.restore_moving_blocks(pos);
                        world.activate_generated_entities(pos);
                    }
                },
            )
            .await?;
        for pos in pending {
            self.pending_activation.push(pos);
        }
        let activated = std::mem::take(&mut changes.activated);
        let migrations = std::mem::take(&mut changes.migrations)
            .into_iter()
            .enumerate()
            .map(|(index, pos)| (pos, index < activated))
            .filter(|&(pos, recover)| {
                if deferred.contains_chunk(pos) {
                    self.defer_migration(pos, recover);
                    return false;
                }
                true
            })
            .collect();
        let pending = self
            .run_chunk_updates(
                migrations,
                |(pos, _)| *pos,
                |world, chunks| {
                    let _scope = ChunkTickScope::enter(world, FxHashSet::default());
                    for (pos, recover) in chunks {
                        if recover {
                            world.recover_generated_hearts(pos);
                        }
                        world.migrate_pending_block_entities(pos);
                    }
                },
            )
            .await?;
        for (pos, recover) in pending {
            self.defer_migration(pos, recover);
        }
        // The water tick belongs to the chunk containing the vein, even
        // when a neighboring chunk was the last one to load.
        let mut veins = std::mem::take(&mut changes.pending_generation);
        veins.retain(|chunk| {
            let pos = Vector2::new(chunk.x, chunk.z);
            if deferred.contains_chunk(pos) {
                self.generation_retries.push(pos);
                return false;
            }
            true
        });
        let pending = self
            .run_chunk_updates(
                veins,
                |chunk| Vector2::new(chunk.x, chunk.z),
                |world, chunks| {
                    let _scope = ChunkTickScope::enter(world, FxHashSet::default());
                    world.finish_generated_blocks(chunks);
                },
            )
            .await?;
        for chunk in pending {
            self.generation_retries.push(Vector2::new(chunk.x, chunk.z));
        }
        Ok(())
    }

    fn defer_migration(&self, pos: Vector2<i32>, recover: bool) {
        if recover {
            self.pending_activation.push(pos);
        } else {
            self.pending_block_entity_migrations.push(pos);
        }
    }

    fn advance_world(self: &Arc<Self>, changes: super::ActiveChunkChanges) -> EnvironmentUpdate {
        let _scope = ChunkTickScope::enter(self, FxHashSet::default());
        self.apply_active_chunk_changes(changes);
        if self.advance_environment() && self.should_skip_night() {
            return EnvironmentUpdate::SkipNight;
        }
        let _tick_lock = self
            .raids_tick_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut raids = self
            .raids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if raids.tick_if_idle(self) {
            EnvironmentUpdate::Complete
        } else {
            EnvironmentUpdate::TickRaids
        }
    }

    fn tick_raids(self: &Arc<Self>) {
        let tick_lock = self
            .raids_tick_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut raids = {
            let mut guard = self
                .raids
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            std::mem::take(&mut *guard)
        };
        let mut actions = Vec::new();
        raids.tick_with_actions(self, &mut |action| actions.push(action));
        {
            let mut guard = self
                .raids
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for (id, raid) in guard.raid_map.drain() {
                raids.raid_map.insert(id, raid);
            }
            if !raids.raid_map.is_empty() {
                self.mark_raid_active();
            }
            raids.next_id = raids.next_id.max(guard.next_id);
            *guard = raids;
        };
        // A callback may save the world and must see the new wave without waiting on this lock.
        drop(tick_lock);
        for action in actions {
            action.apply(self);
        }
    }

    // Sending ticket changes can block on the chunk loader. Only the dragon
    // fight needs to change blocks and entities across regions.
    async fn finish_world_tick(self: &Arc<Self>) -> Result<(), super::region::RegionAccessError> {
        if self.dragon_fight.is_some() {
            let idle = self
                .run_simulation(|world| {
                    world.send_chunk_changes();
                    world.dragon_fight.as_ref().is_none_or(|fight| {
                        fight
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .tick_if_idle(&world)
                    })
                })
                .await?;
            if !idle {
                self.run_shared_gameplay(|world| {
                    if let Some(ref fight) = world.dragon_fight {
                        dragon_fight::DragonFight::tick(fight, &world);
                    }
                })
                .await?;
            }
        } else if self
            .level
            .chunk_loading
            .try_lock()
            .map_or(true, |loading| loading.has_pending_changes())
        {
            self.run_simulation(|world| world.send_chunk_changes())
                .await?;
        }
        Ok(())
    }

    fn send_chunk_changes(&self) {
        self.level
            .chunk_loading
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .send_change();
    }

    // A producer may still be adding work. Only skip the flush if we can
    // inspect every queue without waiting on the async tick thread.
    fn has_pending_block_updates(&self) -> bool {
        !self
            .unsent_block_changes
            .try_lock()
            .is_ok_and(|queue| queue.is_empty())
            || !self.poi_chunk_receiver.is_empty()
            || !self.pending_poi_scans.is_empty()
    }

    async fn tick_players(
        self: &Arc<Self>,
        server: &Arc<Server>,
        players: &[Arc<crate::entity::player::Player>],
        push_entities: bool,
        terrain_deadline: Option<std::time::Instant>,
    ) -> Result<(), super::region::RegionAccessError> {
        if players.is_empty() {
            return Ok(());
        }
        let regional = server.advanced_config.world.region_tick_scheduler;
        let batched = regional || plugins_observe_world_tick(&server.plugin_manager);
        if batched {
            let ticking_server = server.clone();
            self.run_player_batches(players.to_vec(), move |_, player| {
                player.tick_with_chunk_deadline(&ticking_server, terrain_deadline);
            })
            .await?;
        }
        if regional {
            self.publish_player_routes(players).await?;
            // Everyone in the group must finish pushing before anyone picks
            // up an item. A lone player can do both in the same turn.
            if push_entities && players.len() > 1 {
                self.run_player_interactions(players.to_vec(), |_, player| player.push_entities())
                    .await?;
            }
            self.run_player_interaction_batch(
                players.to_vec(),
                push_entities && players.len() == 1,
                touch_entities,
            )
            .await?;
        } else {
            let players = players.to_vec();
            let ticking_server = server.clone();
            self.run_all_regions(move |world| {
                let tick = |player: &Arc<crate::entity::player::Player>| {
                    if world.can_tick_player(player, false) {
                        player.tick_with_chunk_deadline(&ticking_server, terrain_deadline);
                    }
                };
                if !batched {
                    // A handler can register while this job waits for a worker.
                    let phase_guard = ticking_server.plugin_manager.read_handler_registry();
                    if players.len() == 1
                        || plugins_observe_world_tick(&ticking_server.plugin_manager)
                    {
                        drop(phase_guard);
                        players.iter().for_each(tick);
                    } else {
                        let unload_hold = world.level.hold_unloads();
                        let groups = unload_hold.with_chunk_read_cache(|| {
                            players::PlayerTickGroups::collect(&world, &players)
                        });
                        groups.readers.par_chunks(64).for_each(|chunk| {
                            unload_hold.with_chunk_read_cache(|| {
                                for &index in chunk {
                                    tick(&players[index]);
                                }
                            });
                        });
                        groups.local.par_iter().for_each(|group| {
                            for &index in group {
                                tick(&players[index]);
                            }
                        });
                        drop(unload_hold);
                        for index in groups.serial {
                            tick(&players[index]);
                        }
                    }
                }
                // A push can remove a later player or move them to another world.
                let current = || players.iter().filter(|p| world.can_tick_player(p, false));
                if push_entities {
                    for player in current() {
                        player.push_entities();
                    }
                }
                for player in current() {
                    touch_entities(&world, player);
                }
            })
            .await?;
        }
        Ok(())
    }

    pub(super) async fn run_player_interactions(
        self: &Arc<Self>,
        players: Vec<Arc<crate::entity::player::Player>>,
        work: impl Fn(&Self, &Arc<crate::entity::player::Player>) + Send + Sync + 'static,
    ) -> Result<(), super::region::RegionAccessError> {
        self.run_player_interaction_batch(players, false, work)
            .await
    }

    // ASYNC: A player or their vehicle can move while the region is busy.
    async fn run_player_interaction_batch(
        self: &Arc<Self>,
        players: Vec<Arc<crate::entity::player::Player>>,
        push_first: bool,
        work: impl Fn(&Self, &Arc<crate::entity::player::Player>) + Send + Sync + 'static,
    ) -> Result<(), super::region::RegionAccessError> {
        let mut pending: Vec<_> = players
            .into_iter()
            .enumerate()
            .filter(|(_, player)| {
                self.can_tick_player(player, false) && !player.get_entity().is_removed()
            })
            .map(|(index, player)| (index, player, push_first))
            .collect();
        let work = Arc::new(work);
        let apply =
            move |world: &Arc<Self>,
                  context: &pumpkin_scheduler::RegionContext,
                  mut players: Vec<(usize, Arc<crate::entity::player::Player>, bool)>| {
                players.sort_unstable_by_key(|(index, _, _)| *index);
                let mut retry = Vec::new();
                for (index, player, mut push) in players {
                    if !world.try_player_interactions(context, &player, &mut push, &*work)? {
                        retry.push((index, player, push));
                    }
                }
                Ok(retry)
            };
        let mut retrying = if !pending.is_empty()
            && let Some(route) = self.single_player_region(pending.iter().map(|item| &item.1))
        {
            pending = self
                .run_single_region_group(route, pending, apply.clone())
                .await?;
            true
        } else {
            false
        };
        while !pending.is_empty() {
            let mut items = Vec::with_capacity(pending.len());
            for item in pending {
                let mut regions = self.player_interaction_regions(&item.1);
                while retrying
                    && regions.is_empty()
                    && self.can_tick_player(&item.1, false)
                    && !item.1.get_entity().is_removed()
                {
                    // A retired owner can disappear before the replacement is
                    // published. Only a first attempt can be a new login.
                    self.maintain_regions().await?;
                    regions = self.player_interaction_regions(&item.1);
                    if !self.regions().needs_maintenance() {
                        break;
                    }
                }
                if !regions.is_empty() {
                    items.push((regions, item));
                }
            }
            retrying = true;
            pending = self.run_region_groups(items, apply.clone()).await?;
        }
        Ok(())
    }

    fn try_player_interactions(
        self: &Arc<Self>,
        context: &pumpkin_scheduler::RegionContext,
        player: &Arc<crate::entity::player::Player>,
        push: &mut bool,
        work: &impl Fn(&Self, &Arc<crate::entity::player::Player>),
    ) -> Result<bool, pumpkin_scheduler::SchedulerError> {
        while self.can_tick_player(player, false) && !player.get_entity().is_removed() {
            let Some(route) = self
                .regions()
                .published_region_for_member(player.get_entity().region_member())
            else {
                return Ok(false);
            };
            if !context.contains_route(route)
                || self
                    .player_pickup_regions(player, Some(route))
                    .iter()
                    .any(|&other| !context.contains_route(other))
            {
                return Ok(false);
            }
            if !*push {
                return Ok(self
                    .try_player_step(context, route, || work(self, player))?
                    .is_some());
            }
            if self
                .try_player_step(context, route, || player.push_entities())?
                .is_none()
            {
                return Ok(false);
            }
            // Entity cramming can trigger a damage callback. Check the pickup
            // area again without repeating the push.
            *push = false;
        }
        Ok(true)
    }

    pub(super) fn published_member_route(
        &self,
        member: pumpkin_world::region::RegionMember,
    ) -> Result<pumpkin_scheduler::RegionRoute, pumpkin_scheduler::SchedulerError> {
        self.regions()
            .published_region_for_member(member)
            .ok_or_else(|| {
                if self.regions().is_closed() {
                    pumpkin_scheduler::SchedulerError::Stopped
                } else {
                    pumpkin_scheduler::SchedulerError::InactiveRegionContext
                }
            })
    }

    fn player_interaction_regions(
        &self,
        player: &Arc<crate::entity::player::Player>,
    ) -> Vec<pumpkin_scheduler::RegionRoute> {
        // Login can publish the player list before the next region map.
        let Some(route) = self
            .regions()
            .published_region_for_member(player.get_entity().region_member())
        else {
            return Vec::new();
        };
        let mut routes = self.player_pickup_regions(player, Some(route));
        if !routes.contains(&route) {
            routes.push(route);
        }
        routes
    }

    /// A player can pick up items within reach of their mount. Only look up
    /// other regions if the player's region might not cover both hitboxes.
    fn player_pickup_regions(
        &self,
        player: &crate::entity::player::Player,
        published: Option<pumpkin_scheduler::RegionRoute>,
    ) -> Vec<pumpkin_scheduler::RegionRoute> {
        let area = super::pickup_area(player);
        let min = Vector2::new(
            (area.min.x.floor() as i32) >> 4,
            (area.min.z.floor() as i32) >> 4,
        );
        let max = Vector2::new(
            (area.max.x.floor() as i32) >> 4,
            (area.max.z.floor() as i32) >> 4,
        );
        let directory = self.regions();
        if let Some(route) = published
            && directory.covers_member_area(route, player.get_entity().region_member(), min, max)
        {
            return Vec::new();
        }
        directory.routes_in_area(min, max)
    }

    async fn tick_entities(
        self: &Arc<Self>,
        server: &Arc<Server>,
        players: Arc<PlayerRegistry>,
        active: TickingChunks,
    ) -> Result<(usize, TickingChunks), super::region::RegionAccessError> {
        if !server.advanced_config.world.region_tick_scheduler {
            self.maintain_regions().await?;
            let server = server.clone();
            return self
                .run_simulation(move |world| {
                    let plan = world.prepare_entity_ticks(&server, &players, active);
                    let tick = |index| {
                        world
                            .tick_entity_turn(&plan, index, &server, None)
                            .map(|_| ())
                    };
                    let unload_hold = world.level.hold_unloads();
                    if let Some(islands) = &plan.islands {
                        islands.islands.par_iter().with_max_len(1).try_for_each(|batch| {
                            unload_hold.with_chunk_read_cache(|| {
                                let _vis_cap = (!plan.planned_high_visibility).then(
                                    crate::entity::ai::target_predicate::ParallelVisibilityCapGuard::enter,
                                );
                                let _scope = EntityTickScope;
                                batch.iter().copied().try_for_each(tick)
                            })
                        })?;
                    } else {
                        unload_hold.with_chunk_read_cache(|| {
                            let _scope = EntityTickScope;
                            (0..plan.tickable.len()).try_for_each(tick)
                        })?;
                    }
                    drop(unload_hold);
                    world.finish_entity_ticks(&plan);
                    Ok((plan.entity_count, plan.active_chunks))
                })
                .await?;
        }

        let planning = server.clone();
        let plan = self
            .run_simulation(move |world| {
                Arc::new(world.prepare_entity_ticks(&planning, &players, active))
            })
            .await?;
        self.tick_entity_groups(plan.clone(), server.clone())
            .await?;
        let result = (plan.entity_count, plan.active_chunks.clone());
        self.run_simulation(move |world| plan.order_spawns(&world, |_| true))
            .await?;
        Ok(result)
    }

    // On `false`, retry this entity before ticking the rest of its group.
    fn tick_entity_turn(
        self: &Arc<Self>,
        plan: &EntityTicks,
        index: usize,
        server: &Arc<Server>,
        context: Option<super::EntityTurn<'_>>,
    ) -> Result<bool, pumpkin_scheduler::SchedulerError> {
        let entity = plan.entity(index);
        let base = entity.get_entity();
        if base.is_removed() || base.world.load().uuid != self.uuid {
            return Ok(true);
        }
        let operation = || {
            plan.set_order(index);
            if !base.entity_type.allowed_in_peaceful
                && entity.get_mob().is_some()
                && self.level_info.load().difficulty == Difficulty::Peaceful
            {
                if let Some(deferred) = &plan.deferred {
                    deferred
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .push(index);
                } else {
                    self.discard_peaceful_tick(entity.as_ref());
                }
                return Ok(());
            }
            if base.get_vehicle().is_some_and(|vehicle| {
                let ticks_passengers = vehicle.get_player().is_none() || vehicle.is_passenger();
                let carrier = vehicle.get_entity();
                ticks_passengers
                    && !carrier.is_removed()
                    && carrier.has_passenger(base.entity_id)
                    && plan
                        .active_chunks
                        .entities
                        .as_ref()
                        .is_none_or(|selection| {
                            !(selection.ticked(&vehicle)
                                || (plan.active_chunks.has_separate_turn(&vehicle)
                                    && self.can_tick_entity(plan, &vehicle)
                                    && self.level.is_chunk_loaded(&carrier.chunk_pos.load())))
                        })
            }) {
                return Ok(());
            }
            #[cfg(debug_assertions)]
            if context.is_none()
                && let Some(islands) = &plan.islands
            {
                entity_islands::enter(islands, base.entity_id);
            }
            if let Some(selection) = &plan.active_chunks.entities
                && !selection.claim(entity)
            {
                return Ok(());
            }
            tick_entity(entity.as_ref(), server);
            if plan.active_chunks.entities.is_some() && !base.is_removed() && base.has_vehicle() {
                crate::entity::ride_tick(entity.as_ref());
            }
            if !base.is_removed() && base.has_passengers() {
                tick_passengers(
                    entity.as_ref(),
                    plan.ticking_ids(),
                    &plan.active_chunks,
                    server,
                    context,
                )?;
            }
            Ok::<_, pumpkin_scheduler::SchedulerError>(())
        };
        if let Some(context) = context {
            let Some(result) = context.start(self, base.region_member(), operation)? else {
                return Ok(false);
            };
            result?;
        } else {
            operation()?;
        }
        Ok(true)
    }

    fn discard_peaceful_tick(&self, entity: &dyn EntityBase) {
        if self.discard_entity(entity) {
            let base = entity.get_entity();
            base.tick_count.fetch_add(1, Relaxed);
            base.tick_leash(entity);
            base.remove_leash();
        }
    }

    fn finish_entity_ticks(&self, plan: &EntityTicks) {
        let _scope = EntityTickScope;
        for index in plan.take_deferred() {
            let entity = plan.entity(index);
            if entity.get_entity().is_removed()
                || entity.get_entity().world.load().uuid != self.uuid
            {
                continue;
            }
            plan.set_order(index);
            self.discard_peaceful_tick(entity.as_ref());
        }
        order::set_entity_order(None);
        plan.order_spawns(self, |_| true);
    }

    fn prepare_entity_ticks(
        self: &Arc<Self>,
        server: &Arc<Server>,
        players: &[Arc<crate::entity::player::Player>],
        active_chunks: TickingChunks,
    ) -> EntityTicks {
        let entities_to_tick = self.entities.load_full();
        self.refresh_island_world_caches(&entities_to_tick);
        if let Some(selection) = &active_chunks.entities {
            selection.pin_arrivals(&entities_to_tick);
        }
        let entity_count = entities_to_tick.len();
        let tickable = self.tickable_entities(&entities_to_tick, &active_chunks);

        let despawns_in_peaceful = |entity: &dyn EntityBase| {
            !entity.get_entity().entity_type.allowed_in_peaceful && entity.get_mob().is_some()
        };
        let needs_ordered_entity_ticks = {
            let info = self.level_info.load();
            tickable.iter().any(|(index, _)| {
                let entity = &entities_to_tick[*index];
                let base = entity.get_entity();
                // Rideable minecarts can board entities. Command block minecarts can
                // mount them or change difficulty during their turn.
                base.entity_type == &EntityType::MINECART
                    || (info.game_rules.command_blocks_work
                        && base.entity_type == &EntityType::COMMAND_BLOCK_MINECART)
                    || (info.difficulty == Difficulty::Peaceful
                        && despawns_in_peaceful(entity.as_ref()))
            })
        };
        let regional = server.advanced_config.world.region_tick_scheduler;
        // Include idle protectors: a hit can change blocks near a distant heart.
        let passive_writers: Vec<_> = if regional {
            entities_to_tick
                .iter()
                .enumerate()
                .filter_map(|(i, entity)| {
                    entity.get_mob()?.passive_block_writes()?;
                    Some(i)
                })
                .collect()
        } else {
            Vec::new()
        };
        let ordered_callbacks =
            entity_islands::plugins_observe_entity_ticks(&server.plugin_manager)
                || (!passive_writers.is_empty()
                    && entity_islands::plugins_observe_passive_block_writes(
                        &server.plugin_manager,
                    ))
                || tickable.iter().any(|(i, _)| {
                    entities_to_tick[*i]
                        .get_mob()
                        .is_some_and(|mob| mob.requires_serial_tick(&server.plugin_manager))
                });
        // A tickable vehicle carrying a player can cross a mob's hard despawn radius
        // mid-tick; keep entity turns ordered (non-regional globally, regional within
        // each region) so `MobEntity::check_despawn` observes vanilla's live player
        // position. Short-circuit via each player's lock-free `has_vehicle()` flag.
        let has_mounted_player = !needs_ordered_entity_ticks
            && !ordered_callbacks
            && self
                .players
                .load()
                .iter()
                .any(|p| p.get_entity().has_vehicle())
            && tickable
                .iter()
                .any(|(i, _)| has_player_passenger(entities_to_tick[*i].get_entity()));
        let ordered = needs_ordered_entity_ticks || ordered_callbacks || has_mounted_player;
        let planned_high_visibility =
            pumpkin_inventory::entity_equipment::has_high_mob_visibility_equipped();
        let islands = if !regional && !ordered {
            self.plan_entity_islands(
                &server.plugin_manager,
                &server.advanced_config.world.entity_islands,
                players,
                &entities_to_tick,
                &tickable,
                &self.island_schedule,
            )
        } else {
            None
        };
        let defer_removals = if regional {
            !ordered
        } else {
            islands.is_some()
        };
        let first_order = self.level.reserve_entity_tick_orders(tickable.len());
        EntityTicks {
            tickable,
            entity_count,
            active_chunks,
            islands,
            planned_high_visibility,
            ordered_callbacks,
            allow_islands: regional && !ordered && passive_writers.is_empty(),
            passive_writers,
            entities: entities_to_tick,
            ticking: OnceLock::new(),
            deferred: defer_removals.then(Mutex::default),
            first_order,
        }
    }

    #[expect(clippy::too_many_lines)]
    pub(super) fn plan_entity_islands(
        &self,
        plugins: &crate::plugin::PluginManager,
        islands_config: &pumpkin_config::world::EntityIslandsConfig,
        players: &[Arc<crate::entity::player::Player>],
        entities_to_tick: &[Arc<dyn EntityBase>],
        tickable: &[(usize, Vector2<i32>)],
        schedule: &Mutex<entity_islands::Schedule>,
    ) -> Option<entity_islands::Islands> {
        let plan_islands = !entity_islands::plugins_observe_entity_ticks(plugins)
            && !tickable.iter().any(|(idx, _)| {
                entities_to_tick[*idx]
                    .get_mob()
                    .is_some_and(|mob| mob.requires_serial_tick(plugins))
            })
            && schedule
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .should_plan(tickable.len());
        if plan_islands {
            let islands = (|| {
                let mut passive_writes = Vec::new();
                let observes_writes = entity_islands::plugins_observe_passive_block_writes(plugins);
                for entity in entities_to_tick {
                    if let Some(mob) = entity.get_mob()
                        && let Some(reach) = mob.passive_block_writes()
                    {
                        if observes_writes || mob.requires_serial_tick(plugins) {
                            return None;
                        }
                        passive_writes.push((entity.get_entity().entity_id, reach));
                    }
                }
                let unload_hold = self.level.hold_unloads();
                let reports: Vec<_> = tickable
                    .par_chunks(64)
                    .flat_map(|chunk| {
                        unload_hold.with_chunk_read_cache(|| {
                            let _contact_cache = entity_islands::ContactSectionCacheGuard::new();
                            chunk
                                .iter()
                                .map(|(index, _)| {
                                    entity_islands::EntityReach::of(
                                        entities_to_tick[*index].as_ref(),
                                        islands_config,
                                    )
                                })
                                .collect::<Vec<_>>()
                        })
                    })
                    .collect();
                drop(unload_hold);
                let block_write_checks: Vec<_> = reports
                    .iter()
                    .zip(tickable)
                    .map(|(report, (index, _))| {
                        report.block_write_check(entities_to_tick[*index].as_ref())
                    })
                    .collect();
                let mut reaches = entity_islands::resolve(reports, islands_config)?;
                entity_islands::prune_block_writes(
                    self,
                    &mut reaches,
                    &block_write_checks,
                    &passive_writes,
                )?;
                let nodes: Vec<_> = tickable
                    .iter()
                    .map(|(index, _)| entities_to_tick[*index].get_entity().entity_id)
                    .zip(reaches)
                    .collect();
                let idle_entities: Vec<_> = if tickable.len() == entities_to_tick.len() {
                    Vec::new()
                } else {
                    let mut is_ticking = vec![false; entities_to_tick.len()];
                    for &(index, _) in tickable {
                        is_ticking[index] = true;
                    }
                    entities_to_tick
                        .iter()
                        .enumerate()
                        .filter(|(index, _)| !is_ticking[*index])
                        .map(|(_, entity)| {
                            let base = entity.get_entity();
                            (base.entity_id, base.bounding_box.load())
                        })
                        .collect()
                };
                // Includes the vehicle, like the pickup area.
                let player_bodies: Vec<_> = players
                    .iter()
                    .map(|player| (player.get_entity().entity_id, pickup_body(player).0))
                    .collect();
                let mut islands = entity_islands::partition_with_passive_writes(
                    &nodes,
                    &idle_entities,
                    &player_bodies,
                    &passive_writes,
                )?;
                // Start the largest islands first.
                islands
                    .islands
                    .sort_by_key(|island| std::cmp::Reverse(island.len()));
                Some(islands)
            })();
            let parallel = schedule
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .record_plan(islands.as_ref().map_or(tickable.len(), |islands| {
                    islands.islands.first().map_or(0, Vec::len)
                }));
            islands.filter(|_| parallel)
        } else {
            None
        }
    }

    fn apply_block_entity_ticks(self: &Arc<Self>, entities: &[Arc<dyn BlockEntity>]) {
        let mut moving = Vec::new();
        for be in entities {
            if super::MovingBlocks::is_moving_block(be.as_ref()) {
                moving.push(be);
            } else if !be.requires_serial_tick() {
                be.tick(self);
            }
        }
        if !moving.is_empty() {
            self.moving_blocks.tick(self, moving);
        }
        self.finish_block_entity_ticks(entities);
    }

    fn finish_block_entity_ticks(self: &Arc<Self>, entities: &[Arc<dyn BlockEntity>]) {
        // A moving block can trigger a vibration. Tick listeners in order once
        // the other block entities have finished and before comparators update.
        for be in entities {
            if be.requires_serial_tick() {
                be.tick(self);
            }
        }
    }

    fn moving_block_chunks(&self, active: &TickingChunks) -> FxHashSet<Vector2<i32>> {
        self.ring_moving_blocks(active)
            .into_iter()
            .map(|pos| pos.chunk_position())
            .filter(|pos| self.level.is_chunk_loaded(pos))
            .collect()
    }

    /// Ticks the block entities currently in the selected chunks.
    ///
    /// Call this with the regions for `chunks` held. Collecting the instances
    /// here keeps a block entity replaced during the entity phase from getting
    /// one last tick.
    fn tick_block_entities_in<'a>(
        self: &Arc<Self>,
        active: &TickingChunks,
        chunks: impl Iterator<Item = &'a Vector2<i32>> + Clone,
    ) -> usize {
        let mut live = Vec::new();
        for chunk in chunks.clone() {
            if self.level.is_chunk_loaded(chunk)
                && let Some(entries) = self.ticking_block_entities.get(chunk)
            {
                if active.area.contains(chunk) {
                    live.extend(entries.values().cloned());
                } else {
                    live.extend(
                        entries
                            .values()
                            .filter(|be| super::MovingBlocks::is_moving_block(be.as_ref()))
                            .cloned(),
                    );
                }
            }
        }
        self.retain_ready_block_entities(&mut live);
        let count = live.len();
        if count != 0 {
            self.apply_block_entity_ticks(&live);
        }
        // A hopper can change a chest that has no ticker of its own.
        self.flush_block_entities_in(chunks.filter(|&&pos| active.contains(pos)));
        count
    }

    // ASYNC: Wait for the regions that cover the selected chunks.
    async fn run_block_entity_batches(
        self: &Arc<Self>,
        active: TickingChunks,
        loaded: Arc<[Vector2<i32>]>,
        chunks: Vec<Vector2<i32>>,
    ) -> Result<usize, super::region::RegionAccessError> {
        use pumpkin_world::region::cell_at;

        self.run_counted_chunk_updates(
            chunks,
            |pos| *pos,
            move |world, batch| {
                let current = world.level.loaded_active_chunks(&active.area);
                if Arc::ptr_eq(&loaded, &current) {
                    return world.tick_block_entities_in(&active, batch.iter());
                }
                // A neighbour can load while this batch waits. Include it
                // only if its cell belongs to this batch, even after a split.
                let cells: FxHashSet<_> = batch.iter().copied().map(cell_at).collect();
                let ring = batch.iter().filter(|pos| !active.area.contains(pos));
                world.tick_block_entities_in(
                    &active,
                    current
                        .iter()
                        .filter(|&&pos| active.includes(pos) && cells.contains(&cell_at(pos)))
                        .chain(ring),
                )
            },
        )
        .await
    }

    async fn tick_block_entities(
        self: &Arc<Self>,
        server: &Server,
        active_chunks: TickingChunks,
    ) -> Result<usize, super::region::RegionAccessError> {
        if self.block_entities.is_empty() && self.level.chunk_save_hook.load().is_some() {
            return Ok(0);
        }
        if server.advanced_config.world.region_tick_scheduler {
            let loaded = self.level.loaded_active_chunks(&active_chunks.area);
            let chunks = loaded
                .iter()
                .copied()
                .filter(|&pos| active_chunks.includes(pos))
                .chain(self.moving_block_chunks(&active_chunks))
                .collect();
            let count = self
                .run_block_entity_batches(active_chunks, loaded, chunks)
                .await?;
            if self.level.chunk_save_hook.load().is_none() {
                self.attach_level_hooks();
            }
            return Ok(count);
        }
        let world = self.clone();
        let active = active_chunks.clone();
        let block_entities = server
            .simulation_executor
            .run_single_threaded(move || world.block_entities_to_tick(&active))
            .await?;
        let block_entity_count = block_entities.len();
        let parallel = !block_entities.is_empty() && self.moving_blocks.is_empty();
        if parallel {
            self.run_region_batches(
                block_entities.clone(),
                |be| be.get_position().chunk_position(),
                |world, be| {
                    if !be.requires_serial_tick() {
                        be.tick(world);
                    }
                },
            )
            .await?;
        }
        self.run_simulation(move |world| {
            if parallel {
                world.finish_block_entity_ticks(&block_entities);
            } else {
                world.apply_block_entity_ticks(&block_entities);
            }
            // As in active_block_entities, visit the smaller set on a whole-world turn.
            if world.block_entities.len() < active_chunks.area.len() {
                world.flush_changed_block_entities(|queues| {
                    queues.drain_matching(|pos| active_chunks.contains(pos))
                });
            } else {
                world.flush_block_entities_in(
                    active_chunks
                        .area
                        .iter()
                        .filter(|&&pos| active_chunks.includes(pos)),
                );
            }
        })
        .await?;
        if self.level.chunk_save_hook.load().is_none() {
            self.attach_level_hooks();
        }
        Ok(block_entity_count)
    }
}

/// Returns `true` when any registered event handler could fire synchronously during
/// `World::tick_players` or `World::apply_weather_and_spawning`.
///
/// Uses an allowlist of events that only fire outside those tick phases (server tick
/// boundaries, lifecycle, login/join/leave, chat, commands, pings) so newly added gameplay
/// events fail safe and preserve serial ordering / live weather reads automatically.
pub(super) fn plugins_observe_world_tick(plugins: &crate::plugin::PluginManager) -> bool {
    use crate::plugin::{
        Payload,
        player::{
            player_chat::PlayerChatEvent, player_command_send::PlayerCommandSendEvent,
            player_join::PlayerJoinEvent, player_leave::PlayerLeaveEvent,
            player_login::PlayerLoginEvent,
        },
        server::{
            list_ping::ServerListPingEvent, plugin_disable::PluginDisableEvent,
            plugin_enable::PluginEnableEvent, server_broadcast::ServerBroadcastEvent,
            server_command::ServerCommandEvent, server_load::ServerLoadEvent,
            server_tick_end::ServerTickEndEvent, server_tick_start::ServerTickStartEvent,
            service_register::ServiceRegisterEvent, service_unregister::ServiceUnregisterEvent,
            tab_complete::TabCompleteEvent,
        },
        world::world_load::{WorldLoadEvent, WorldUnloadEvent},
    };

    let handlers = plugins.handlers.load();
    handlers.iter().any(|(&event_name, list)| {
        !list.is_empty()
            && ![
                ServerTickStartEvent::get_name_static(),
                ServerTickEndEvent::get_name_static(),
                ServerLoadEvent::get_name_static(),
                ServerBroadcastEvent::get_name_static(),
                ServerCommandEvent::get_name_static(),
                ServerListPingEvent::get_name_static(),
                PluginEnableEvent::get_name_static(),
                PluginDisableEvent::get_name_static(),
                ServiceRegisterEvent::get_name_static(),
                ServiceUnregisterEvent::get_name_static(),
                TabCompleteEvent::get_name_static(),
                PlayerJoinEvent::get_name_static(),
                PlayerLeaveEvent::get_name_static(),
                PlayerLoginEvent::get_name_static(),
                PlayerChatEvent::get_name_static(),
                PlayerCommandSendEvent::get_name_static(),
                WorldLoadEvent::get_name_static(),
                WorldUnloadEvent::get_name_static(),
            ]
            .contains(&event_name)
    })
}

#[cfg(test)]
mod tests {
    use crate::entity::{Entity, EntityBase, ai::test_support, passive::cow::CowEntity};
    use pumpkin_data::{dimension::Dimension, entity::EntityType};
    use pumpkin_util::math::{vector2::Vector2, vector3::Vector3};
    use pumpkin_world::chunk::ChunkData;
    use std::sync::{Arc, atomic::Ordering};

    pub(super) async fn active_raid(world: &Arc<crate::world::World>) -> crate::world::raid::Raid {
        use crate::world::raid::Raid;
        use pumpkin_util::{difficulty::Difficulty, math::position::BlockPos};
        world.level_info.rcu(|info| {
            let mut info = (**info).clone();
            info.difficulty = Difficulty::Normal;
            info.game_rules.raids = true;
            info
        });
        let center = BlockPos::new(8, 64, 8);
        let pos = center.chunk_position();
        world
            .level
            .insert_loaded_chunk(pos, ChunkData::empty_sync(0, 0));
        world
            .level
            .get_entity_chunk(pos)
            .await
            .live
            .store(true, Ordering::Release);
        let mut raid = Raid::new(1, center, Difficulty::Normal);
        raid.started = true;
        raid
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_victory_handler_can_save_the_finished_raid() -> Result<(), Box<dyn std::error::Error>>
    {
        use crate::{
            plugin::{
                BoxFuture, EventRwHandler,
                api::events::{
                    EventPriority, entity::entity_potion_effect::EntityPotionEffectEvent,
                },
            },
            server::Server,
            world::raid::Raid,
        };
        use std::sync::atomic::AtomicUsize;

        struct Save(Arc<AtomicUsize>);
        impl EventRwHandler<EntityPotionEffectEvent> for Save {
            fn handle<'a>(
                &'a self,
                server: &'a Arc<Server>,
                _: &'a mut EntityPotionEffectEvent,
            ) -> BoxFuture<'a, ()> {
                Box::pin(async move {
                    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
                    let published = world.raids_tick_lock.try_lock().is_ok()
                        && world
                            .raids
                            .lock()
                            .unwrap()
                            .raid_map
                            .get(&1)
                            .is_some_and(Raid::is_victory);
                    if published && world.save().await.is_ok() {
                        self.0.fetch_add(1, Ordering::Relaxed);
                    }
                })
            }
        }

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (hero, _peer) = test_support::java_sound_recipient(&server, &world, "Hero")?;
        let saved = Arc::new(AtomicUsize::new(0));
        server.plugin_manager.register_blocking(
            Arc::new(Save(saved.clone())),
            EventPriority::Normal,
            None,
        );
        let mut raid = active_raid(&world).await;
        raid.groups_spawned = raid.num_groups;
        raid.post_raid_ticks = 40;
        raid.heroes_of_the_village.insert(hero.gameprofile.id);
        world.raids.lock().unwrap().raid_map.insert(1, raid);
        world.tick_raids();
        world.tick_raids();
        assert_eq!(saved.load(Ordering::Relaxed), 1);
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_mount_handler_can_save_the_new_wave() -> Result<(), Box<dyn std::error::Error>> {
        use crate::{
            plugin::{
                BoxFuture, EventRwHandler,
                api::events::{EventPriority, entity::entity_mount::EntityMountEvent},
            },
            server::Server,
        };
        use std::sync::atomic::AtomicUsize;

        struct Save(Arc<AtomicUsize>);
        impl EventRwHandler<EntityMountEvent> for Save {
            fn handle<'a>(
                &'a self,
                server: &'a Arc<Server>,
                _: &'a mut EntityMountEvent,
            ) -> BoxFuture<'a, ()> {
                Box::pin(async move {
                    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
                    let published = world.raids_tick_lock.try_lock().is_ok()
                        && world
                            .raids
                            .lock()
                            .unwrap()
                            .raid_map
                            .get(&1)
                            .is_some_and(|raid| raid.groups_spawned == 5);
                    if published && world.save().await.is_ok() {
                        self.0.fetch_add(1, Ordering::Relaxed);
                    }
                })
            }
        }

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let saved = Arc::new(AtomicUsize::new(0));
        server.plugin_manager.register_blocking(
            Arc::new(Save(saved.clone())),
            EventPriority::Normal,
            None,
        );
        let mut raid = active_raid(&world).await;
        raid.groups_spawned = 4;
        raid.raid_cooldown_ticks = 1;
        raid.wave_spawn_pos = Some(raid.center);
        world.raids.lock().unwrap().raid_map.insert(1, raid);
        world.tick_raids();
        assert_eq!(saved.load(Ordering::Relaxed), 1);
        assert!(world.entities.load().iter().any(|entity| {
            entity
                .get_entity()
                .get_vehicle()
                .is_some_and(|vehicle| vehicle.get_entity().entity_type == &EntityType::RAVAGER)
        }));
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_piston_batch_cannot_prune_positions_in_another_region()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::block::entities::piston::PistonBlockEntity;
        use pumpkin_data::{Block, BlockDirection};
        use pumpkin_util::math::position::BlockPos;

        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let here = BlockPos::new(8, 64, 8);
        let far = BlockPos::new(4096, 64, 8);
        world
            .level
            .insert_loaded_chunk(here.chunk_position(), ChunkData::empty_sync(0, 0));
        let piston = Arc::new(PistonBlockEntity::new(
            here,
            Block::STONE.default_state,
            BlockDirection::Up,
            true,
            false,
        ));
        world.add_block_entity(piston.clone());
        world.moving_blocks.track(far);
        let tracked = || {
            world
                .moving_blocks
                .in_chunks(|pos| pos == far.chunk_position())
        };

        let moving = world.get_live_block_entity(&here).ok_or("missing piston")?;
        world.apply_block_entity_ticks(&[moving]);
        assert_eq!(piston.current_progress.load(), 0.5);
        assert_eq!(tracked(), [far]);
        world
            .tick_block_entities(&server, std::iter::once(here.chunk_position()).collect())
            .await?;
        assert!(tracked().is_empty());
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_region_flushes_only_its_own_block_entity_changes()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::block::entities::{BlockEntity, chest::ChestBlockEntity};
        use pumpkin_data::{Block, item::Item, item_stack::ItemStack};
        use pumpkin_inventory::Inventory;
        use pumpkin_util::math::position::BlockPos;
        use pumpkin_world::world::BlockFlags;

        for regional in [false, true] {
            let folder = tempfile::tempdir()?;
            let server = test_support::server_with(&folder, |config| {
                config.world.region_tick_scheduler = regional;
            })
            .await?;
            let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
            let chunks = [Vector2::new(0, 0), Vector2::new(1, 0), Vector2::new(100, 0)];
            for pos in chunks {
                world
                    .level
                    .insert_loaded_chunk(pos, ChunkData::empty_sync(pos.x, pos.y));
            }
            if regional {
                world.level.maintain_regions_for(chunks).await?;
                assert!(world.regions().has_multiple_regions());
            }
            let chests = chunks.map(|chunk| {
                let pos = BlockPos::new(chunk.x * 16 + 3, 64, 3);
                // Reads the chest to its north.
                let comparator = pos.add(0, 0, 1);
                let flags = BlockFlags::UPDATE_KNOWN_SHAPE | BlockFlags::SKIP_BLOCK_ADDED_CALLBACK;
                for (pos, block) in [
                    (pos, &Block::CHEST),
                    (comparator.down(), &Block::STONE),
                    (comparator, &Block::COMPARATOR),
                ] {
                    world.set_block_state(&pos, block.default_state.id, flags);
                }
                let chest = Arc::new(ChestBlockEntity::new(pos));
                world.add_block_entity(chest.clone());
                chest
            });
            world.flush_block_entities();
            let flushed = || {
                chests.each_ref().map(|chest| {
                    let comparator = chest.position.add(0, 0, 1);
                    let updated = world.is_block_tick_scheduled(&comparator, &Block::COMPARATOR);
                    assert_eq!(updated, !chest.is_comparator_dirty());
                    assert_eq!(updated, !chest.is_dirty());
                    updated
                })
            };
            for chest in &chests {
                chest.set_stack(0, ItemStack::new(5, &Item::DIAMOND));
            }
            assert_eq!(flushed(), [false, false, false]);

            // The first two chunks share a cell. Only the first is active, even when a
            // moving piston brings the second chunk into the batch.
            let active = [chunks[0], chunks[2]].into_iter().collect();
            if regional {
                world.tick_block_entities_in(&active, chunks[..2].iter());
                assert_eq!(flushed(), [true, false, false]);
            }
            world.tick_block_entities(&server, active).await?;
            assert_eq!(flushed(), [true, false, true]);
            world
                .tick_block_entities(&server, chunks.into_iter().collect())
                .await?;
            assert_eq!(flushed(), [true, true, true]);
            server.shutdown().await;
        }
        Ok(())
    }

    #[tokio::test]
    async fn pistons_wait_for_entities_and_tick_once_in_the_ring()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::block::entities::{hopper::HopperBlockEntity, piston::PistonBlockEntity};
        use pumpkin_data::{Block, BlockDirection};
        use pumpkin_util::math::position::BlockPos;

        for regional in [false, true] {
            let folder = tempfile::tempdir()?;
            let server = if regional {
                test_support::regional_server(&folder).await?
            } else {
                test_support::server(&folder).await?
            };
            let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
            let chunks = [Vector2::new(0, 0), Vector2::new(1, 0)];
            for pos in chunks {
                world
                    .level
                    .insert_loaded_chunk(pos, ChunkData::empty_sync(pos.x, pos.y));
                test_support::load_entities(&world, pos);
            }
            world.level.maintain_regions_for(chunks).await?;
            let moving = [8, 24, 25].map(|x| {
                let piston = Arc::new(PistonBlockEntity::new(
                    BlockPos::new(x, 64, 8),
                    Block::STONE.default_state,
                    BlockDirection::Up,
                    true,
                    false,
                ));
                world.add_block_entity(piston.clone());
                piston
            });
            let hopper = Arc::new(HopperBlockEntity::new(BlockPos::new(26, 64, 8)));
            hopper.cooldown_time.store(8, Ordering::Relaxed);
            world.add_block_entity(hopper.clone());

            let active = || std::iter::once(chunks[0]).collect();
            assert_eq!(world.tick_block_entities(&server, active()).await?, 0);
            world.level.get_tick_data(
                &mut pumpkin_world::level::TickData::default(),
                &std::iter::once(chunks[0]).collect(),
                0,
            );
            assert_eq!(world.tick_block_entities(&server, active()).await?, 3);
            for piston in moving {
                assert_eq!(piston.current_progress.load(), 0.5);
            }
            assert_eq!(hopper.cooldown_time.load(Ordering::Relaxed), 8);
            server.shutdown().await;
        }
        Ok(())
    }

    #[tokio::test]
    async fn block_event_flushes_its_change_after_the_region_becomes_available()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_data::Block;
        use pumpkin_util::math::position::BlockPos;

        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let pos = BlockPos::new(1, 64, 1);
        let chunk = pos.chunk_position();
        world
            .level
            .loaded_chunks
            .insert(chunk, ChunkData::empty_sync(0, 0));
        world.level.maintain_regions_for([chunk]).await?;
        let route = world.regions().region_at(chunk).ok_or("missing region")?;
        let held = world.regions().owner(route)?.begin(route).await?;
        world.register_block_change(pos, Block::NOTE_BLOCK.default_state.id);
        world.add_synced_block_event(pos, &Block::NOTE_BLOCK, 0, 0);
        world.flush_tick_blocks().await?;
        assert!(
            world
                .unsent_block_changes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .contains_key(&pos)
        );
        drop(held);
        // Simulate one cancelled flush and another still waiting for the owner.
        let deferred = super::DeferredRegions::default();
        let cancelled = world.pending_tick_blocks(&deferred);
        assert_eq!(cancelled.len(), 1);
        drop(cancelled);
        let mut final_flush = world.pending_tick_blocks(&deferred);
        assert_eq!(final_flush.len(), 1);
        world
            .regions()
            .owner(route)?
            .run(route, |_| async {
                let events = world
                    .synced_block_event_queue
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .iter()
                    .copied()
                    .collect();
                world.apply_block_events(events);
                assert!(world.unsent_block_changes.lock().unwrap().is_empty());
                world.take_tick_blocks(&mut final_flush);
                assert!(final_flush.is_empty(), "the event already sent this update");

                world.register_block_change(pos, Block::STONE.default_state.id);
                let mut earlier = world.pending_tick_blocks(&deferred);
                world.register_block_change(pos, Block::DIRT.default_state.id);
                world.take_tick_blocks(&mut earlier);
                assert_eq!(earlier, [(pos, Block::DIRT.default_state.id)]);
                Ok(())
            })
            .await?;
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn pending_block_ticks_follow_the_region_across_workers()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_data::Block;
        use pumpkin_util::math::position::BlockPos;

        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let pos = BlockPos::new(8, 64, 8);
        let chunks = [pos.chunk_position(), Vector2::new(256, 0)];
        for chunk in chunks {
            world
                .level
                .loaded_chunks
                .insert(chunk, ChunkData::empty_sync(chunk.x, chunk.y));
        }
        world.level.maintain_regions_for(chunks).await?;
        let first = world
            .regions()
            .region_at(chunks[0])
            .ok_or("Missing region")?;
        let second = world
            .regions()
            .region_at(chunks[1])
            .ok_or("Missing neighbor")?;
        let held = world.regions().owner(first)?.begin(first).await?;
        let other = world.regions().owner(second)?.begin(second).await?;
        let context = held.context();
        context.with(|| {
            let pending = std::iter::once((pos, Block::REPEATER.id)).collect();
            let scope = super::ChunkTickScope::enter(&world, pending);
            std::thread::scope(|threads| {
                threads.spawn(|| {
                    context.with(|| {
                        assert!(world.is_handling_tick());
                        assert!(world.will_block_tick_this_tick(&pos, &Block::REPEATER));
                    });
                    other.context().with(|| {
                        assert!(!world.is_handling_tick());
                        assert!(!world.will_block_tick_this_tick(&pos, &Block::REPEATER));
                    });
                });
            });
            scope.start_block_tick(pos, &Block::REPEATER);
            assert!(!world.will_block_tick_this_tick(&pos, &Block::REPEATER));
        });
        context.with(|| assert!(!world.is_handling_tick()));
        Ok(())
    }

    #[tokio::test]
    async fn sync_player_interactions_keep_world_order_with_a_plugin()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::player::Player;
        use pumpkin_scheduler::RegionContext;
        use std::sync::mpsc;

        struct Contact(Entity, mpsc::Sender<(&'static str, i32)>);
        impl Contact {
            fn assert_regions_reserved(&self) {
                let context = RegionContext::current().unwrap();
                let owners = self.0.world.load().regions().owners();
                assert!(
                    owners
                        .iter()
                        .all(|owner| context.contains_route(owner.route()))
                );
            }
        }

        impl EntityBase for Contact {
            fn get_entity(&self) -> &Entity {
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
                self.assert_regions_reserved();
                self.1
                    .send(("push", player.get_entity().entity_id))
                    .unwrap();
            }
            fn receives_player_touch(&self) -> bool {
                true
            }
            fn on_player_collision(&self, player: &Arc<Player>) {
                self.assert_regions_reserved();
                self.1.send(("touch", player.entity_id())).unwrap();
            }
        }

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        assert!(!server.advanced_config.world.region_tick_scheduler);
        server.plugin_manager.load_test_plugin(&server).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (first, _peer) = test_support::java_sound_recipient(&server, &world, "First")?;
        let (second, _peer2) = test_support::java_sound_recipient(&server, &world, "Second")?;
        let (send, received) = mpsc::channel();
        let chunks = [Vector2::new(256, 0), Vector2::new(0, 0)];
        for (player, chunk) in [&first, &second].into_iter().zip(chunks) {
            world
                .level
                .insert_loaded_chunk(chunk, ChunkData::empty_sync(chunk.x, chunk.y));
            let pos = Vector3::new(f64::from(chunk.x * 16 + 8), 64., 8.);
            player.get_entity().set_pos(pos);
            player.set_client_loaded(true);
            let entity = Entity::new(world.clone(), pos, &EntityType::ARMOR_STAND);
            assert!(world.add_entity_silent(Arc::new(Contact(entity, send.clone()))));
        }
        world.level.maintain_regions_for(chunks).await?;
        let players = world.players.load_full();
        world.tick_players(&server, &players, true, None).await?;
        assert_eq!(
            received.try_iter().collect::<Vec<_>>(),
            [
                ("push", first.entity_id()),
                ("push", second.entity_id()),
                ("touch", first.entity_id()),
                ("touch", second.entity_id()),
            ]
        );
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn sync_player_ticks_skip_a_departed_player_in_the_snapshot()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (left, _peer) = test_support::java_sound_recipient(&server, &world, "Left")?;
        let (active, _peer2) = test_support::java_sound_recipient(&server, &world, "Active")?;
        world
            .level
            .insert_loaded_chunk(Vector2::new(0, 0), ChunkData::empty_sync(0, 0));
        let snapshot = world.players.load_full();
        for player in snapshot.iter() {
            player.get_entity().set_pos(Vector3::new(8., 64., 8.));
            player.set_client_loaded(true);
        }
        let before = left.tick_counter.load(Ordering::Relaxed);
        let active_before = active.tick_counter.load(Ordering::Relaxed);
        assert!(world.remove_player(&left, false).await.is_some());
        assert!(Arc::ptr_eq(&left.world(), &world));
        world.tick_players(&server, &snapshot, true, None).await?;
        assert_eq!(left.tick_counter.load(Ordering::Relaxed), before);
        assert_eq!(
            active.tick_counter.load(Ordering::Relaxed),
            active_before + 1
        );
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_player_moved_by_a_push_retries_only_the_pickup()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_scheduler::RegionContext;
        use std::sync::atomic::AtomicUsize;

        struct MoveOnPush(Entity, Arc<AtomicUsize>);
        impl EntityBase for MoveOnPush {
            fn get_entity(&self) -> &Entity {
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
                self.1.fetch_add(1, Ordering::Relaxed);
                player.get_entity().set_pos(Vector3::new(4104., 64., 8.));
            }
        }

        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let chunks = [Vector2::new(0, 0), Vector2::new(256, 0)];
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Miner")?;
        player.get_entity().set_pos(Vector3::new(8., 64., 8.));
        let pushes = Arc::new(AtomicUsize::new(0));
        // A second push would hit the entity at the destination.
        for chunk in chunks {
            world
                .level
                .loaded_chunks
                .insert(chunk, ChunkData::empty_sync(chunk.x, chunk.y));
            let pos = Vector3::new(f64::from(chunk.x * 16 + 8), 64., 8.);
            let entity = Entity::new(world.clone(), pos, &EntityType::ARMOR_STAND);
            assert!(world.add_entity_silent(Arc::new(MoveOnPush(entity, pushes.clone()))));
        }
        world.level.maintain_regions_for(chunks).await?;
        let destination = world
            .regions()
            .region_at(chunks[1])
            .ok_or("Missing destination")?;
        let pickups = Arc::new(AtomicUsize::new(0));
        let calls = pickups.clone();
        world
            .run_player_interaction_batch(vec![player], true, move |_, player| {
                assert_eq!(player.get_entity().chunk_pos.load(), chunks[1]);
                assert!(
                    RegionContext::current()
                        .unwrap()
                        .contains_route(destination)
                );
                calls.fetch_add(1, Ordering::Relaxed);
            })
            .await?;
        assert_eq!(pushes.load(Ordering::Relaxed), 1);
        assert_eq!(pickups.load(Ordering::Relaxed), 1);
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_busy_region_keeps_its_scheduled_ticks_while_another_advances()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_data::Block;
        use pumpkin_util::math::position::BlockPos;
        use pumpkin_world::{region::RegionTickTime, tick::TickPriority};
        use std::time::{Duration, Instant};

        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let chunks = [Vector2::new(0, 0), Vector2::new(256, 0)];
        world.level_info.rcu(|info| {
            let mut info = (**info).clone();
            info.game_rules.spawn_mobs = false;
            info.game_rules.advance_weather = false;
            info
        });
        let cows = chunks.map(|chunk| {
            let data = ChunkData::empty_sync(chunk.x, chunk.y);
            data.set_block_absolute_y(4, 64, 4, Block::DIRT_PATH.default_state.id);
            world.level.chunk_listener.process_new_chunk(chunk, &data);
            world.level.loaded_chunks.insert(chunk, data);
            let cow = CowEntity::new(Entity::new(
                world.clone(),
                Vector3::new(f64::from(chunk.x * 16 + 8), 64.0, 8.0),
                &EntityType::COW,
            ));
            assert!(world.add_entity_silent(cow.clone()));
            cow
        });
        world.forced_chunks.lock().unwrap().extend(chunks);
        world.level.maintain_regions_for(chunks).await?;
        for chunk in chunks {
            let data = world.level.get_entity_chunk(chunk).await;
            world.activate_entity_chunk(&data);
        }
        let positions = chunks.map(|chunk| BlockPos::new(chunk.x * 16 + 4, 64, 4));
        for pos in positions {
            world.schedule_block_tick(&Block::DIRT_PATH, pos, 0, TickPriority::Normal);
            world.queue_block_updates(&[(pos, Block::DIRT_PATH.default_state.id)]);
        }
        let route = world
            .regions()
            .region_at(chunks[0])
            .ok_or("Missing region")?;
        let held = world.regions().owner(route)?.begin(route).await?;
        // This test controls which region is busy. Keep the simulated deadlines
        // ahead of real time so a slow debug build doesn't also miss a tick.
        let base = Instant::now() + Duration::from_secs(5);
        let pulse = |index| {
            let scheduled = base + Duration::from_millis(50 * index);
            world.tick_at(
                &server,
                Some(RegionTickTime {
                    scheduled,
                    now: scheduled,
                    interval: Duration::from_millis(50),
                }),
            )
        };
        for index in 0..3u64 {
            tokio::time::timeout(Duration::from_secs(5), pulse(index)).await??;
        }
        assert_eq!(cows[0].get_entity().tick_count.load(Ordering::Relaxed), 0);
        assert_eq!(cows[1].get_entity().tick_count.load(Ordering::Relaxed), 3);
        assert_eq!(world.get_block(&positions[0]).id, Block::DIRT_PATH.id);
        assert!(world.is_block_tick_scheduled(&positions[0], &Block::DIRT_PATH));
        assert_eq!(world.get_block(&positions[1]).id, Block::DIRT.id);
        assert_eq!(world.pending_poi_scans.len(), 1);
        drop(held);
        pulse(3).await?;
        assert!(world.pending_poi_scans.is_empty());
        assert_eq!(cows[0].get_entity().tick_count.load(Ordering::Relaxed), 1);
        assert_eq!(cows[1].get_entity().tick_count.load(Ordering::Relaxed), 4);
        assert_eq!(world.get_block(&positions[0]).id, Block::DIRT.id);
        assert!(!world.is_block_tick_scheduled(&positions[0], &Block::DIRT_PATH));
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn block_updates_flush_before_events_in_inactive_chunks()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_data::Block;
        use pumpkin_util::math::position::BlockPos;

        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        assert!(!world.has_pending_block_updates());
        let pos = BlockPos::new(1, 64, 1);
        world.queue_block_updates(&[(pos, Block::STONE.default_state.id)]);
        assert!(world.has_pending_block_updates());
        world.tick(&server).await?;
        assert!(!world.has_pending_block_updates());
        world.add_synced_block_event(pos, &Block::STONE, 0, 0);
        world.add_synced_block_event(pos, &Block::STONE, 0, 0);
        world.tick(&server).await?;
        assert_eq!(world.synced_block_event_queue.lock().unwrap().len(), 1);
        let chunk = pos.chunk_position();
        world
            .level
            .loaded_chunks
            .insert(chunk, ChunkData::empty_sync(0, 0));
        world.level.maintain_regions_for([chunk]).await?;
        *world.active_chunks.write().unwrap() = Arc::new(std::iter::once(chunk).collect());
        server.tick_players_and_network().await?;
        assert_eq!(world.synced_block_event_queue.lock().unwrap().len(), 1);
        world
            .tick_block_events(&pumpkin_world::region::DeferredRegions::default())
            .await?;
        assert!(world.synced_block_event_queue.lock().unwrap().is_empty());
        assert!(world.level.chunk_save_hook.load().is_some());
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn sculk_water_waits_for_its_region_after_a_neighbor_loads()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_data::{Block, block_properties::WaterLikeProperties};
        use pumpkin_nbt::tag::NbtTag;
        use pumpkin_util::math::position::BlockPos;
        use pumpkin_world::generation::feature::features::sculk::vein::VeinRules;

        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let pos = BlockPos::new(8, 64, 0);
        let owner = pos.chunk_position();
        let neighbor = pos.north().chunk_position();
        let chunk = ChunkData::empty_sync(0, 0);
        chunk.set_block_absolute_y(8, 64, 0, Block::WATER.default_state.id);
        chunk.custom_data.lock().unwrap().put(
            VeinRules::PENDING_VEINS,
            NbtTag::LongArray(vec![pos.as_long()]),
        );
        world.level.loaded_chunks.insert(owner, chunk.clone());
        world
            .level
            .loaded_chunks
            .insert(neighbor, ChunkData::empty_sync(0, -1));
        world.level.maintain_regions_for([owner, neighbor]).await?;

        // Another flow holds the vein's chunk when its neighbor loads.
        let held = world
            .level
            .reserve_vein_owner(&chunk)
            .ok_or("Missing vein chunk")?;
        world.pending_activation.push(neighbor);
        world.update_active_chunks();
        drop(held);

        // Only the retry remains. It must still wait for the region's next turn.
        let route = world
            .regions()
            .region_at(owner)
            .ok_or("Missing vein region")?;
        let mut deferred = super::DeferredRegions::default();
        world
            .regions()
            .defer_regions(&mut deferred, &std::iter::once(route).collect());
        world.tick_world_environment(&deferred, None).await?;
        assert_eq!(
            world.get_block_state_id(&pos.down()),
            Block::AIR.default_state.id
        );

        world
            .tick_world_environment(&super::DeferredRegions::default(), None)
            .await?;
        let falling = WaterLikeProperties { level: 8 }.to_state_id(&Block::WATER);
        assert_eq!(world.get_block_state_id(&pos.down()), falling);
        assert!(world.generation_retries.is_empty());
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn idle_environment_and_active_spawn_chunks_leave_unrelated_regions_free()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::world::natural_spawner::SpawnState;
        use pumpkin_util::math::position::BlockPos;
        use std::time::Duration;

        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let near = Vector2::new(0, 0);
        let far = Vector2::new(256, 0);
        for pos in [near, far] {
            world
                .level
                .loaded_chunks
                .insert(pos, ChunkData::empty_sync(pos.x, pos.y));
        }
        world.level.maintain_regions_for([near, far]).await?;
        world.level_info.rcu(|info| {
            let mut info = (**info).clone();
            info.game_rules.spawn_mobs = true;
            info.game_rules.advance_weather = false;
            info
        });
        // Simulation distance can include chunks that haven't loaded yet.
        let missing = Vector2::new(512, 0);
        assert!(world.regions().region_at(missing).is_none());
        let active: super::TickingChunks = [near, missing].into_iter().collect();
        // Finish initial chunk activation and let the special spawners start their timers.
        world
            .tick_world_environment(&super::DeferredRegions::default(), None)
            .await?;
        world.tick_weather_and_spawning(active.clone(), 0).await?;
        let age = world.get_world_age();
        let raid_ticks = world.raids.lock().unwrap().tick_counter;
        let unrelated = world
            .regions()
            .owner(world.regions().region_at(far).unwrap())?;
        let held = unrelated.begin(unrelated.route()).await?;
        tokio::time::timeout(
            Duration::from_secs(5),
            world.tick_world_environment(&super::DeferredRegions::default(), None),
        )
        .await??;
        assert_eq!(world.get_world_age(), age + 1);
        assert_eq!(world.raids.lock().unwrap().tick_counter, raid_ticks + 1);

        let route = world.regions().region_at(near).unwrap();
        let mut weather = world.plan_weather_and_spawning(active.clone(), 0, true);
        assert_eq!(weather.routes(&world), Some(Vec::new()));
        weather.precipitation =
            crate::world::Precipitation::Samples(vec![BlockPos::new(15, 64, 0)]);
        assert_eq!(weather.routes(&world), Some(vec![route]));
        let mut state = SpawnState::empty();
        state.set_spawnable_chunk_count(1024);
        world.spawn_state.store(Arc::new(state));
        let spawn = world.plan_weather_and_spawning(active.clone(), 0, true);
        assert!(!spawn.spawn_list.is_empty());
        assert_eq!(spawn.routes(&world), Some(vec![route]));
        let owner = world.regions().owner(route)?;
        let before = owner.completed_operations();
        tokio::time::timeout(
            Duration::from_secs(5),
            world.tick_weather_and_spawning(active, 0),
        )
        .await??;
        assert_eq!(owner.completed_operations(), before + 1);
        assert_eq!(
            world
                .level
                .loaded_chunks
                .get(&near)
                .unwrap()
                .inhabited_time
                .load(Ordering::Relaxed),
            2
        );
        assert_eq!(
            world
                .level
                .loaded_chunks
                .get(&far)
                .unwrap()
                .inhabited_time
                .load(Ordering::Relaxed),
            0
        );
        drop(held);
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn high_tick_speed_does_not_wait_for_a_deferred_region()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let ready = Vector2::new(0, 0);
        let busy = Vector2::new(256, 0);
        for pos in [ready, busy] {
            world
                .level
                .loaded_chunks
                .insert(pos, ChunkData::empty_sync(pos.x, pos.y));
        }
        world.level.maintain_regions_for([ready, busy]).await?;
        world.level_info.rcu(|info| {
            let mut info = (**info).clone();
            info.game_rules.spawn_mobs = false;
            info.game_rules.random_tick_speed = 49;
            info
        });
        let owner = world
            .regions()
            .owner(world.regions().region_at(busy).unwrap())?;
        let held = owner.begin(owner.route()).await?;
        let arriving = Vector2::new(128, 0);
        world
            .level
            .loaded_chunks
            .insert(arriving, ChunkData::empty_sync(arriving.x, arriving.y));
        let mut strikes = Vec::new();
        tokio::time::timeout(
            std::time::Duration::from_secs(3),
            world.tick_late_chunks(
                [ready, arriving].into_iter().collect(),
                49,
                false,
                &mut strikes,
            ),
        )
        .await??;
        for (pos, expected) in [(ready, 1), (arriving, 1), (busy, 0)] {
            assert_eq!(
                world
                    .level
                    .loaded_chunks
                    .get(&pos)
                    .unwrap()
                    .inhabited_time
                    .load(Ordering::Relaxed),
                expected
            );
        }
        drop(held);
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn spawning_only_reserves_loaded_chunks_near_players()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::world::natural_spawner::SpawnState;
        use pumpkin_util::math::position::BlockPos;

        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let near = Vector2::new(0, 0);
        let loading = Vector2::new(1, 0);
        let far = Vector2::new(256, 0);
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Explorer")?;
        player.get_entity().set_pos(Vector3::new(8., 64., 8.));
        for chunk in [near, far] {
            world
                .level
                .loaded_chunks
                .insert(chunk, ChunkData::empty_sync(chunk.x, chunk.y));
        }
        world.level.maintain_regions_for([near, far]).await?;
        world
            .spawn_state
            .store(Arc::new(SpawnState::new(1024, &world.entities, &world)));
        let active = [near, loading, far].into_iter().collect();
        let mut ticks = world.plan_weather_and_spawning(active, 0, false);
        let route = world.regions().region_at(near).unwrap();
        assert_eq!(ticks.spawning_chunks, [near]);
        assert_eq!(ticks.routes(&world), Some(vec![route]));

        // Weather still reaches a loaded chunk outside the mob spawning radius.
        world
            .level
            .loaded_chunks
            .insert(loading, ChunkData::empty_sync(loading.x, loading.y));
        ticks.precipitation = crate::world::Precipitation::Samples(vec![BlockPos::new(4096, 0, 0)]);
        let routes = ticks.routes(&world).ok_or("Missing weather regions")?;
        assert!(routes.contains(&route));
        assert!(routes.contains(&world.regions().region_at(far).unwrap()));
        assert_eq!(ticks.spawning_chunks, [near]);
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn pending_weather_finishes_a_cancelled_region_merge()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_util::math::position::BlockPos;

        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let chunks = [Vector2::new(0, 0), Vector2::new(64, 0)];
        for pos in chunks {
            world
                .level
                .loaded_chunks
                .insert(pos, ChunkData::empty_sync(pos.x, pos.y));
        }
        world.level.maintain_regions_for(chunks).await?;
        let route = world.regions().region_at(chunks[0]).unwrap();
        let owner = world.regions().owner(route)?;
        let held = owner.begin(route).await?;
        let callback = owner.enter(&held.context())?;
        let active = chunks.into_iter().collect();
        let mut ticks = world.plan_weather_and_spawning(active, 0, false);
        ticks.precipitation = crate::world::Precipitation::Samples(vec![BlockPos::new(0, 0, 0)]);
        let pending = world.try_apply_weather_and_spawning(ticks)?;
        assert!(pending.is_some());
        let middle = Vector2::new(32, 0);
        world
            .level
            .loaded_chunks
            .insert(middle, ChunkData::empty_sync(32, 0));
        // Cancel the merge after it has stopped the old regions, while
        // the callback still prevents it from publishing their replacement.
        let mut merge = Box::pin(world.level.maintain_regions_for([middle]));
        assert!(futures::poll!(&mut merge).is_pending());
        drop(merge);
        assert!(!world.regions().is_current(route));
        drop(callback);
        drop(held);
        world.finish_weather_and_spawning(pending).await?;
        let merged = world.regions().region_at(middle).unwrap();
        assert_eq!(world.regions().region_at(chunks[0]), Some(merged));
        assert_eq!(world.regions().region_at(chunks[1]), Some(merged));
        assert_eq!(world.regions().owner(merged)?.completed_operations(), 1);
        for chunk in chunks {
            assert_eq!(
                world
                    .level
                    .loaded_chunks
                    .get(&chunk)
                    .unwrap()
                    .inhabited_time
                    .load(Ordering::Relaxed),
                1
            );
        }
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn precipitation_finishes_in_a_ready_region_while_another_waits()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_util::math::position::BlockPos;
        use std::time::Duration;

        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let chunks = [Vector2::new(0, 0), Vector2::new(256, 0)];
        for chunk in chunks {
            world
                .level
                .loaded_chunks
                .insert(chunk, ChunkData::empty_sync(chunk.x, chunk.y));
        }
        world.level.maintain_regions_for(chunks).await?;
        let owner = |pos| {
            world
                .regions()
                .owner(world.regions().region_at(pos).unwrap())
        };
        let busy = owner(chunks[0])?;
        let ready = owner(chunks[1])?;
        let held = busy.begin(busy.route()).await?;
        let active = chunks.into_iter().collect();
        let mut ticks = world.plan_weather_and_spawning(active, 0, false);
        ticks.precipitation = crate::world::Precipitation::Samples(vec![
            BlockPos::new(0, 0, 0),
            BlockPos::new(4096, 0, 0),
        ]);
        let pending = world.try_apply_weather_and_spawning(ticks)?;
        // The first attempt may have reserved and released the ready region
        // before finding the busy one. Count only the work that follows.
        let before = ready.completed_operations();
        let release = async {
            while ready.completed_operations() == before {
                tokio::task::yield_now().await;
            }
            drop(held);
        };
        let (result, ()) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(world.finish_weather_and_spawning(pending), release)
        })
        .await?;
        result?;
        assert_eq!(ready.completed_operations(), before + 1);
        for chunk in chunks {
            assert_eq!(
                world
                    .level
                    .loaded_chunks
                    .get(&chunk)
                    .unwrap()
                    .inhabited_time
                    .load(Ordering::Relaxed),
                1
            );
        }
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn chunk_ticks_take_one_turn_per_connected_region()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_data::{Block, fluid::Fluid};
        use pumpkin_util::math::position::BlockPos;
        use pumpkin_world::{
            level::{RandomTickSample, TickData},
            tick::OrderedTick,
        };

        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        // The two adjacent cells share a region. The distant cell has its own.
        let chunks = [
            Vector2::new(-32, 0),
            Vector2::new(0, 0),
            Vector2::new(256, 0),
        ];
        let mut ticks = TickData::default();
        for chunk in chunks {
            world
                .level
                .loaded_chunks
                .insert(chunk, ChunkData::empty_sync(chunk.x, chunk.y));
            let position = BlockPos::new(chunk.x * 16, 64, 0);
            ticks
                .block_ticks
                .push(OrderedTick::new(position, &Block::STONE));
            ticks
                .fluid_ticks
                .push(OrderedTick::new(position, &Fluid::WATER));
            ticks.random_ticks.push(RandomTickSample {
                position,
                tick_block: true,
                tick_fluid: true,
            });
        }
        world.level.maintain_regions_for(chunks).await?;
        let routes = world.regions().routes();
        assert_eq!(routes.len(), 2);
        let mut owners = Vec::new();
        for route in routes {
            let owner = world.regions().owner(route)?;
            owners.push((owner.completed_operations(), owner));
        }
        world
            .apply_chunk_ticks(ticks, &crate::world::TickingChunks::default())
            .await?;
        for (before, owner) in owners {
            assert_eq!(owner.completed_operations(), before + 1);
        }
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_player_who_left_the_tick_keeps_their_velocity_for_the_destination()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (leaving, _peer) = test_support::java_sound_recipient(&server, &world, "Departing")?;
        let (staying, _peer2) = test_support::java_sound_recipient(&server, &world, "Staying")?;
        let earlier = world.players.load_full();
        assert!(world.remove_player(&leaving, false).await.is_some());
        let push = Vector3::new(0.5, 0., 0.);
        for player in &*earlier {
            let entity = player.get_entity();
            entity.push_impulse.store(push);
            entity.velocity_dirty.store(true, Ordering::SeqCst);
        }
        world
            .tick_entity_tracking(&server, earlier, &super::TickingChunks::default())
            .await?;
        assert!(leaving.get_entity().velocity_dirty.load(Ordering::SeqCst));
        assert_eq!(leaving.get_entity().push_impulse.load(), push);
        assert!(!staying.get_entity().velocity_dirty.load(Ordering::SeqCst));
        assert_eq!(staying.get_entity().push_impulse.load(), Vector3::default());
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn tracking_waits_only_for_regions_with_viewers_or_entities()
    -> Result<(), Box<dyn std::error::Error>> {
        use std::time::Duration;

        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let chunks = [Vector2::new(0, 0), Vector2::new(256, 0)];
        for pos in chunks {
            world
                .level
                .loaded_chunks
                .insert(pos, ChunkData::empty_sync(pos.x, pos.y));
        }
        let (viewer, _peer) = test_support::java_sound_recipient(&server, &world, "Observer")?;
        viewer.get_entity().set_pos(Vector3::new(8.0, 64.0, 8.0));
        let cow = CowEntity::new(Entity::new(
            world.clone(),
            Vector3::new(4.0, 64.0, 4.0),
            &EntityType::COW,
        ));
        assert!(world.add_entity_silent(cow.clone()));
        world.level.maintain_regions_for(chunks).await?;
        let far = world.regions().owner(
            world
                .regions()
                .region_at(chunks[1])
                .ok_or("Missing far region")?,
        )?;
        let held = far.begin(far.route()).await?;
        let players = world.players.load_full();
        tokio::time::timeout(
            Duration::from_secs(5),
            world.tick_entity_tracking(&server, players.clone(), &super::TickingChunks::default()),
        )
        .await??;
        drop(held);
        let near = world.regions().owner(
            world
                .regions()
                .region_at(chunks[0])
                .ok_or("Missing near region")?,
        )?;
        cow.get_entity().set_pos(Vector3::new(4104.0, 64.0, 4.0));
        world.maintain_regions().await?;
        let before = far.completed_operations();
        world
            .tick_entity_tracking(&server, players, &super::TickingChunks::default())
            .await?;
        assert!(far.completed_operations() > before);
        assert!(near.completed_operations() > 0);
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn riders_mounted_after_planning_follow_the_vehicle_without_ticking()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::r#type::from_type;

        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let position = Vector3::new(0.5, 64., 0.5);
        let horse = from_type(
            &EntityType::SKELETON_HORSE,
            position,
            &world,
            uuid::Uuid::new_v4(),
        );
        assert!(world.add_entity_silent(horse.clone()));
        world.maintain_regions().await?;
        let route = world.published_member_route(horse.get_entity().region_member())?;
        let owner = world.regions().owner(route)?;
        let rider = from_type(
            &EntityType::SKELETON,
            position,
            &world,
            uuid::Uuid::new_v4(),
        );
        owner
            .try_run(|context| {
                assert!(world.add_entity_silent(rider.clone()));
                assert!(
                    horse
                        .get_entity()
                        .add_passenger_forced(horse.clone(), rider.clone())
                );
                assert!(
                    world
                        .published_member_route(rider.get_entity().region_member())
                        .is_err()
                );
                let seat = rider.get_entity().pos.load();
                let movement = Vector3::new(1.0, 0.0, 0.0);
                horse.get_entity().set_pos(position + movement);
                super::tick_passengers(
                    horse.as_ref(),
                    &rustc_hash::FxHashSet::default(),
                    &super::TickingChunks::default(),
                    &server,
                    Some(super::super::EntityTurn::Region(context)),
                )?;
                assert_eq!(rider.get_entity().pos.load(), seat + movement);
                Ok::<_, pumpkin_scheduler::SchedulerError>(())
            })?
            .ok_or("horse region busy")??;
        assert!(rider.get_entity().has_vehicle());
        assert_eq!(rider.get_entity().tick_count.load(Ordering::Relaxed), 0);
        world.maintain_regions().await?;
        let ticking = std::iter::once(rider.get_entity().entity_id).collect();
        owner
            .try_run(|context| {
                super::tick_passengers(
                    horse.as_ref(),
                    &ticking,
                    &super::TickingChunks::default(),
                    &server,
                    Some(super::super::EntityTurn::Region(context)),
                )
            })?
            .ok_or("horse region busy")??;
        assert_eq!(rider.get_entity().tick_count.load(Ordering::Relaxed), 1);
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn regional_entity_ticks_keep_riders_with_their_vehicle_and_skip_unrelated_regions()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let chunks = [Vector2::new(0, 0), Vector2::new(256, 0)];
        let empty = Vector2::new(512, 0);
        for pos in chunks.into_iter().chain([empty]) {
            world
                .level
                .loaded_chunks
                .insert(pos, ChunkData::empty_sync(pos.x, pos.y));
        }
        *world
            .active_chunks
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            Arc::new(chunks.into_iter().collect());
        let mut cows = Vec::new();
        for chunk in chunks {
            for index in 0..8 {
                let cow = CowEntity::new(Entity::new(
                    world.clone(),
                    Vector3::new(f64::from(chunk.x * 16 + index + 4), 64.0, 8.0),
                    &EntityType::COW,
                ));
                world.add_entity_silent(cow.clone());
                cows.push(cow);
            }
        }
        // The rider is registered in the second region until its vehicle moves it.
        assert!(
            cows[0]
                .get_entity()
                .add_passenger_forced(cows[0].clone(), cows[8].clone())
        );
        world
            .level
            .maintain_regions_for(chunks.into_iter().chain([empty]))
            .await?;
        let route = world
            .regions()
            .region_at(empty)
            .ok_or("Missing empty region")?;
        let unrelated = world.regions().owner(route)?;
        let before = unrelated.completed_operations();
        world
            .tick_entities(
                &server,
                Arc::default(),
                world.ticking_chunks(&super::DeferredRegions::default()),
            )
            .await?;
        assert_eq!(unrelated.completed_operations(), before);
        for cow in cows {
            assert_eq!(cow.get_entity().tick_count.load(Ordering::Relaxed), 1);
        }
        for chunk in chunks {
            let route = world
                .regions()
                .region_at(chunk)
                .ok_or("Missing entity region")?;
            assert!(world.regions().owner(route)?.completed_operations() > 0);
        }
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_waiting_entity_can_move_without_repeating_a_ready_regions_tick()
    -> Result<(), Box<dyn std::error::Error>> {
        use std::time::Duration;
        use tokio::time::timeout;

        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let chunks = [Vector2::new(0, 0), Vector2::new(256, 0)];
        let [waiting, ready] = chunks.map(|pos| {
            world
                .level
                .loaded_chunks
                .insert(pos, ChunkData::empty_sync(pos.x, pos.y));
            let cow = CowEntity::new(Entity::new(
                world.clone(),
                Vector3::new(f64::from(pos.x * 16 + 4), 64.0, 8.0),
                &EntityType::COW,
            ));
            world.add_entity_silent(cow.clone());
            cow
        });
        *world.active_chunks.write().unwrap() = Arc::new(chunks.into_iter().collect());
        world.level.maintain_regions_for(chunks).await?;
        let source = world
            .regions()
            .region_at(chunks[0])
            .ok_or("Missing source")?;
        let held = world.regions().owner(source)?.begin(source).await?;
        let deferred = super::DeferredRegions::default();
        let mut ticks = std::pin::pin!(world.tick_entities(
            &server,
            Arc::default(),
            world.ticking_chunks(&deferred)
        ));
        timeout(Duration::from_secs(5), async {
            while ready.get_entity().tick_count.load(Ordering::Relaxed) == 0 {
                tokio::select! {
                    result = &mut ticks => panic!("Entity phase finished before the move: {:?}", result.map(|(count, _)| count)),
                    () = tokio::task::yield_now() => {}
                }
            }
        }).await?;
        assert_eq!(waiting.get_entity().tick_count.load(Ordering::Relaxed), 0);
        waiting
            .get_entity()
            .set_pos(Vector3::new(4104.0, 64.0, 8.0));
        drop(held);
        timeout(Duration::from_secs(5), ticks).await??;
        for cow in [waiting, ready] {
            assert_eq!(cow.get_entity().tick_count.load(Ordering::Relaxed), 1);
        }
        server.shutdown().await;
        Ok(())
    }
}

#[cfg(test)]
mod delivery_tests {
    use super::*;
    use pumpkin_data::{dimension::Dimension, fluid::Fluid};
    use pumpkin_world::{
        chunk::ChunkData,
        tick::{ActiveChunks, TickPriority},
    };

    #[tokio::test]
    async fn cancelling_dispatch_while_the_chunk_is_busy_restores_its_updates()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::regional_server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let pos = BlockPos::new(8, 64, 8);
        let chunk = pos.chunk_position();
        world
            .level
            .loaded_chunks
            .insert(chunk, ChunkData::empty_sync(chunk.x, chunk.y));
        world
            .level
            .get_entity_chunk(chunk)
            .await
            .live
            .store(true, std::sync::atomic::Ordering::Release);
        world.level.queue_entity_tick_update(chunk);
        world.level.maintain_regions_for([chunk]).await?;
        let route = world.regions().region_at(chunk).ok_or("missing region")?;
        let held = world.regions().owner(route)?.begin(route).await?;
        world
            .level
            .schedule_block_tick(&Block::REPEATER, pos, 0, TickPriority::Normal);
        world
            .level
            .schedule_fluid_tick(&Fluid::WATER, pos, 0, TickPriority::Low);
        let active = Arc::new(std::iter::once(chunk).collect::<ActiveChunks>());
        let area = TickingChunks {
            area: active.clone(),
            ..TickingChunks::default()
        };
        let collect = || {
            world
                .level
                .collect_chunk_ticks(&active, 0, &DeferredRegions::default())
        };
        let mut dispatch = Box::pin(world.apply_chunk_ticks(collect(), &area));
        assert!(futures::poll!(&mut dispatch).is_pending());
        assert!(!world.level.is_block_tick_scheduled(&pos, &Block::REPEATER));
        assert!(world.level.is_fluid_tick_scheduled(&pos, &Fluid::WATER));
        drop(dispatch);
        assert!(world.level.is_block_tick_scheduled(&pos, &Block::REPEATER));
        assert!(world.level.is_fluid_tick_scheduled(&pos, &Fluid::WATER));
        drop(held);
        world.apply_chunk_ticks(collect(), &area).await?;
        let empty = collect();
        assert!(empty.block_ticks.is_empty() && empty.fluid_ticks.is_empty());
        server.shutdown().await;
        Ok(())
    }
}

#[cfg(test)]
mod batch_tests {
    use super::*;

    #[tokio::test]
    async fn will_tick_this_tick_sees_only_ticks_not_run_yet()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let pos = |x| BlockPos::new(x, 0, 0);
        let pending = (1..=3).map(|x| (pos(x), Block::REPEATER.id)).collect();
        let scope = ChunkTickScope::enter(&world, pending);
        assert!(world.will_block_tick_this_tick(&pos(1), &Block::REPEATER));
        scope.start_block_tick(pos(1), &Block::REPEATER);
        assert!(!world.will_block_tick_this_tick(&pos(1), &Block::REPEATER));
        assert!(world.will_block_tick_this_tick(&pos(2), &Block::REPEATER));
        assert!(!world.will_block_tick_this_tick(&pos(2), &Block::OBSERVER));
        scope.start_block_tick(pos(2), &Block::REPEATER);
        assert!(!world.will_block_tick_this_tick(&pos(2), &Block::REPEATER));
        assert!(world.will_block_tick_this_tick(&pos(3), &Block::REPEATER));
        drop(scope);
        assert!(!world.will_block_tick_this_tick(&pos(3), &Block::REPEATER));
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn pending_ticks_survive_nested_batches_and_region_callbacks()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let first = BlockPos::new(8, 64, 8);
        let second = BlockPos::new(9, 64, 8);
        let chunk = first.chunk_position();
        world.level.loaded_chunks.insert(
            chunk,
            pumpkin_world::chunk::ChunkData::empty_sync(chunk.x, chunk.y),
        );
        world.level.maintain_regions_for([chunk]).await?;
        let route = world.regions().region_at(chunk).ok_or("missing region")?;
        let pending = |pos| std::iter::once((pos, Block::REPEATER.id)).collect();
        let outer = ChunkTickScope::enter(&world, pending(first));
        let inner = ChunkTickScope::enter(&world, pending(second));
        assert!(world.will_block_tick_this_tick(&first, &Block::REPEATER));
        assert!(world.will_block_tick_this_tick(&second, &Block::REPEATER));
        inner.start_block_tick(second, &Block::REPEATER);
        assert!(!world.will_block_tick_this_tick(&second, &Block::REPEATER));
        drop(inner);
        world
            .regions()
            .owner(route)?
            .try_run(|_| {
                assert!(world.will_block_tick_this_tick(&first, &Block::REPEATER));
            })?
            .ok_or("region busy")?;
        outer.start_block_tick(first, &Block::REPEATER);
        assert!(!world.will_block_tick_this_tick(&first, &Block::REPEATER));
        drop(outer);
        assert!(!ChunkTickScope::is_active(&world));
        world.level.shutdown().await;
        Ok(())
    }
}
