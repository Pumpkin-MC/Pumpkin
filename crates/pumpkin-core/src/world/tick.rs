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

use super::{TickingChunks, World, dragon_fight, touch_entities};
use crate::{
    block::{OnScheduledTickArgs, RandomTickArgs},
    entity::EntityBase,
    server::Server,
};
use pumpkin_data::Block;
use pumpkin_util::math::{position::BlockPos, vector2::Vector2};
use pumpkin_world::level::{RandomTickSample, TickData};
use pumpkin_world::region::DeferredRegions;
use rustc_hash::FxHashSet;
use std::sync::Arc;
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
pub(super) enum ChunkTick {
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
            Self::Random(tick) => tick.position.chunk_position(),
        }
    }

    fn apply_batch(world: &Arc<World>, ticks: impl Iterator<Item = Self> + Clone) {
        // Block ticks precede fluid and random ticks. A repeater can ask
        // whether another block is still due while its own callback runs.
        let pending = ticks
            .clone()
            .map_while(|tick| match tick {
                Self::Block(pos, block, _) => Some((pos, block.id)),
                _ => None,
            })
            .collect();
        let scope = ChunkTickScope::enter(world, pending);
        for tick in ticks {
            Self::apply(world, &scope, tick);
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
}
impl ChunkTick {
    pub(super) fn iter(data: &TickData) -> impl Iterator<Item = Self> + Clone {
        let blocks =
            data.block_ticks.iter().enumerate().map(|(index, tick)| {
                Self::Block(tick.position, tick.value, data.block_claim(index))
            });
        let fluids =
            data.fluid_ticks.iter().enumerate().map(|(index, tick)| {
                Self::Fluid(tick.position, tick.value, data.fluid_claim(index))
            });
        let random = data.random_ticks.iter().copied().map(Self::Random);
        blocks.chain(fluids).chain(random)
    }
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

    /// Runs one world tick to completion.
    ///
    /// # Errors
    ///
    /// Returns an error if the scheduler cannot run a phase of the tick.
    // ASYNC: Waits for region locks and CPU results between gameplay phases.
    pub async fn tick(
        self: &Arc<Self>,
        server: &Arc<Server>,
    ) -> Result<(), super::region::RegionAccessError> {
        if self.regions().is_closed() {
            return Ok(());
        }
        let start = std::time::Instant::now();
        self.maintain_regions().await?;
        let deferred = DeferredRegions::default();
        if self.has_pending_block_updates() {
            self.flush_tick_blocks_except(&deferred).await?;
            self.scan_tick_pois(&deferred).await?;
        }
        let t_packets = std::time::Instant::now();
        self.process_packets_except(server, &deferred).await?;
        let packet_elapsed = t_packets.elapsed();
        self.tick_world_environment(&deferred).await?;
        let level = self.level.clone();
        if !level.light_engine.queues_empty() {
            server
                .simulation_executor
                .run_single_threaded(move || level.light_engine.drain_queued(&level))
                .await?;
        }
        let t_chunks = std::time::Instant::now();
        self.tick_ready_chunks(&deferred).await?;
        let chunk_elapsed = t_chunks.elapsed();
        self.tick_block_events(&deferred).await?;

        let players = self.ticking_players(&deferred);
        let player_count = players.len();

        let t_players = std::time::Instant::now();
        self.tick_players(server, &players).await?;
        self.encoded_chunk_cache.clear();
        let player_elapsed = t_players.elapsed();

        self.drain_pending_portal_teleports().await?;
        let server = server.clone();
        let (entity_count, entity_elapsed, block_entity_count, block_entity_elapsed) = self
            .run_simulation(move |world| world.tick_entities(&server, &players))
            .await?;
        self.finish_world_tick().await?;
        self.maintain_regions().await?;
        let total_elapsed = start.elapsed();
        if total_elapsed.as_millis() > 50 {
            debug!(
                "Slow Tick [{}ms]: Packets: {:?} | Chunks: {:?} | Players({}): {:?} | Entities({}): {:?} | Block Entities({}): {:?}",
                total_elapsed.as_millis(),
                packet_elapsed,
                chunk_elapsed,
                player_count,
                player_elapsed,
                entity_count,
                entity_elapsed,
                block_entity_count,
                block_entity_elapsed,
            );
        }
        Ok(())
    }

    #[expect(
        clippy::rc_buffer,
        reason = "reuse the published player list when every region is ready"
    )]
    pub(super) fn ticking_players(
        &self,
        deferred: &DeferredRegions,
    ) -> Arc<Vec<Arc<crate::entity::player::Player>>> {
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
        let active = self.ticking_chunks(deferred);
        let mut waiting = FxHashSet::default();
        loop {
            let events = self.ready_block_events(&active, &waiting);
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

    // ASYNC: Activating a chunk can spawn entities. Reserve only the regions that changed.
    async fn tick_world_environment(
        self: &Arc<Self>,
        deferred: &DeferredRegions,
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
        if matches!(update, EnvironmentUpdate::Complete) {
            return Ok(());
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
        let _tick_lock = self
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
        raids.tick(self);
        {
            let mut guard = self
                .raids
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for (id, raid) in guard.raid_map.drain() {
                raids.raid_map.insert(id, raid);
            }
            raids.next_id = raids.next_id.max(guard.next_id);
            *guard = raids;
        };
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
    ) -> Result<(), super::region::RegionAccessError> {
        let ticking_server = server.clone();
        self.run_player_batches(players.to_vec(), move |_, player| {
            player.tick(&ticking_server);
        })
        .await?;
        let push_entities = server.tick_rate_manager.runs_normally();
        if server.advanced_config.world.region_tick_scheduler {
            self.maintain_regions().await?;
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
            self.run_simulation(move |world| {
                if push_entities {
                    for player in &players {
                        player.push_entities();
                    }
                }
                for player in &players {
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
                Arc::ptr_eq(&player.world(), self) && !player.get_entity().is_removed()
            })
            .map(|(index, player)| (index, player, push_first))
            .collect();
        let work = Arc::new(work);
        let mut retrying = false;
        while !pending.is_empty() {
            let mut items = Vec::with_capacity(pending.len());
            for item in pending {
                let mut regions = self.player_interaction_regions(&item.1);
                while retrying
                    && regions.is_empty()
                    && Arc::ptr_eq(&item.1.world(), self)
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
            let work = work.clone();
            pending = self
                .run_region_groups(items, move |world, context, mut players| {
                    players.sort_unstable_by_key(|(index, _, _)| *index);
                    let mut retry = Vec::new();
                    for (index, player, mut push) in players {
                        if !world.try_player_interactions(context, &player, &mut push, &*work)? {
                            retry.push((index, player, push));
                        }
                    }
                    Ok(retry)
                })
                .await?;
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
        while Arc::ptr_eq(&player.world(), self) && !player.get_entity().is_removed() {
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
                context.with_region(route, || work(self, player))?;
                break;
            }
            context.with_region(route, || player.push_entities())?;
            // Entity cramming can trigger a damage callback. Check the pickup
            // area again without repeating the push.
            *push = false;
        }
        Ok(true)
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
}

#[cfg(test)]
mod tests {
    use crate::entity::{Entity, EntityBase, ai::test_support};
    use pumpkin_data::{dimension::Dimension, entity::EntityType};
    use pumpkin_util::math::{vector2::Vector2, vector3::Vector3};
    use pumpkin_world::chunk::ChunkData;
    use std::sync::{Arc, atomic::Ordering};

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
        world.tick_world_environment(&deferred).await?;
        assert_eq!(
            world.get_block_state_id(&pos.down()),
            Block::AIR.default_state.id
        );

        world
            .tick_world_environment(&super::DeferredRegions::default())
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
            .tick_world_environment(&super::DeferredRegions::default())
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
            world.tick_world_environment(&super::DeferredRegions::default()),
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
            deferred: None,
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
