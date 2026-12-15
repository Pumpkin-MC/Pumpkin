//! Runs world tick phases after locking the regions each phase can access.
//!
//! Entity islands group objects that can interact. Their batches lock the affected regions
//! before running on CPU workers. Batches using the same region are combined. Their required
//! regions are checked again after waiting because entities may have moved in the meantime.
//!
//! In regional mode, each region runs scheduled block ticks, scheduled fluid ticks and
//! random ticks in that order. A region can start its fluid ticks while another is still
//! ticking blocks. Weather and spawning wait for every region to finish.
//!
//! Player input and block entities use their current positions to select a region.
//! When a phase can affect the whole world, it locks all regions. The world still
//! advances one tick at a time.

use super::{
    World, dragon_fight, entity_islands, order, pickup_body, tick_entity, tick_passengers,
    touch_entities,
};
use crate::{
    block::{OnScheduledTickArgs, RandomTickArgs, entities::BlockEntity},
    entity::EntityBase,
    server::Server,
};
use pumpkin_data::entity::EntityType;
use pumpkin_util::{
    Difficulty,
    math::{position::BlockPos, vector2::Vector2},
};
use pumpkin_world::level::{RandomTickSample, TickData};
use rayon::prelude::*;
use rustc_hash::FxHashSet;
use std::{sync::Arc, sync::atomic::Ordering::Relaxed};
use tracing::debug;

#[derive(Clone, Copy)]
enum ChunkTick {
    Block(BlockPos),
    Fluid(BlockPos),
    Random(RandomTickSample),
}

impl ChunkTick {
    const fn chunk(&self) -> Vector2<i32> {
        match self {
            Self::Block(pos) | Self::Fluid(pos) => pos.chunk_position(),
            Self::Random(tick) => tick.position.chunk_position(),
        }
    }

    fn apply(world: &Arc<World>, tick: Self) {
        match tick {
            Self::Block(pos) => {
                let block = world.get_block(&pos);
                if let Some(pumpkin_block) = world.block_registry.get_pumpkin_block(block.id) {
                    pumpkin_block.on_scheduled_tick(OnScheduledTickArgs {
                        world,
                        block,
                        position: &pos,
                    });
                }
            }
            Self::Fluid(pos) => {
                let fluid = world.get_fluid(&pos);
                if let Some(pumpkin_fluid) = world.block_registry.get_pumpkin_fluid(fluid.id) {
                    pumpkin_fluid.on_scheduled_tick(world, fluid, &pos);
                }
            }
            Self::Random(tick) => {
                let pos = tick.position;
                let (block, fluid) = match (tick.tick_block, tick.tick_fluid) {
                    (true, true) => {
                        let (b, f) = world.get_block_and_fluid(&pos);
                        (Some(b), Some(f))
                    }
                    (true, false) => (Some(world.get_block(&pos)), None),
                    (false, true) => (None, Some(world.get_fluid(&pos))),
                    (false, false) => (None, None),
                };
                if let Some(block) = block
                    && let Some(pumpkin_block) = world.block_registry.get_pumpkin_block(block.id)
                {
                    pumpkin_block.random_tick(RandomTickArgs {
                        world,
                        block,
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

/// Keeps one entity list and access plan while waiting for regions and running their jobs.
struct EntityTicks {
    #[expect(
        clippy::rc_buffer,
        reason = "retain the roster snapshot without cloning each entity"
    )]
    entities: Arc<Vec<Arc<dyn EntityBase>>>,
    tickable: Vec<(usize, Vector2<i32>)>,
    entity_count: usize,
    active_chunks: Arc<FxHashSet<Vector2<i32>>>,
    islands: Option<entity_islands::Islands>,
    reaches: Option<Vec<entity_islands::TickReach>>,
    first_order: u64,
    // Region assignment version and completed operation count when the plan was built.
    owner_versions: rustc_hash::FxHashMap<pumpkin_scheduler::RegionDomainId, (u64, u64)>,
}

impl EntityTicks {
    fn entity(&self, index: usize) -> &Arc<dyn EntityBase> {
        &self.entities[self.tickable[index].0]
    }
}

struct EntityTickScope;

impl Drop for EntityTickScope {
    fn drop(&mut self) {
        order::set_entity_order(None);
        #[cfg(debug_assertions)]
        entity_islands::leave();
    }
}

impl World {
    /// Runs chunk callbacks in the order supplied by the level. In regional mode,
    /// each region takes its lock once for all three lists.
    pub(super) async fn apply_chunk_ticks(
        self: &Arc<Self>,
        ticks: TickData,
    ) -> Result<(), super::region::RegionAccessError> {
        let blocks = ticks
            .block_ticks
            .into_iter()
            .map(|tick| ChunkTick::Block(tick.position));
        let fluids = ticks
            .fluid_ticks
            .into_iter()
            .map(|tick| ChunkTick::Fluid(tick.position));
        let random = ticks.random_ticks.into_iter().map(ChunkTick::Random);
        if self
            .server
            .upgrade()
            .is_some_and(|server| server.advanced_config.world.region_tick_scheduler)
        {
            self.run_chunk_tick_batches(
                blocks.chain(fluids).chain(random),
                ChunkTick::chunk,
                ChunkTick::apply,
            )
            .await
        } else {
            self.run_region_batches(blocks, ChunkTick::chunk, ChunkTick::apply)
                .await?;
            self.run_region_batches(fluids, ChunkTick::chunk, ChunkTick::apply)
                .await?;
            self.run_region_batches(random, ChunkTick::chunk, ChunkTick::apply)
                .await
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "tick phases keep their ordering across executor boundaries"
    )]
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
        self.run_shared_gameplay(|world| {
            world.flush_block_updates();
            world.flush_synced_block_events();
            // Scan newly loaded chunks for POIs before the packets, so `/locate poi` finds them.
            world.process_poi_chunks();
            // Vanilla `processPacketsAndTick` handles every player's queued packets before the level
            // tick advances time and runs scheduled ticks, and so before any player ticks.
        })
        .await?;
        let t_packets = std::time::Instant::now();
        self.run_player_batches(
            self.players.load_full().iter().cloned().collect(),
            |_, player| player.process_inbound_packets(),
        )
        .await?;
        let packet_elapsed = t_packets.elapsed();
        self.run_shared_gameplay(|world| {
            world.update_active_chunks();
            world.tick_environment();
            let _tick_lock = world
                .raids_tick_lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut raids = {
                let mut guard = world
                    .raids
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                std::mem::take(&mut *guard)
            };
            raids.tick(&world);
            {
                let mut guard = world
                    .raids
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                for (id, raid) in guard.raid_map.drain() {
                    raids.raid_map.insert(id, raid);
                }
                raids.next_id = raids.next_id.max(guard.next_id);
                *guard = raids;
            };
        })
        .await?;
        let level = self.level.clone();
        server
            .simulation_executor
            .run_single_threaded(move || level.light_engine.drain_queued(&level))
            .await?;
        let t_chunks = std::time::Instant::now();
        self.tick_chunks().await?;
        let chunk_elapsed = t_chunks.elapsed();

        let players = self.players.load_full();
        let player_count = players.len();

        let t_players = std::time::Instant::now();
        self.tick_players(server, &players).await?;
        let player_elapsed = t_players.elapsed();

        self.drain_pending_portal_teleports().await?;
        let t_entities = std::time::Instant::now();
        let (entity_count, active_chunks) = self.tick_entities(server, &players).await?;
        let entity_elapsed = t_entities.elapsed();

        self.run_shared_gameplay(move |world| {
            // Like vanilla `sendChanges`: before the next tick's packets
            for player in players.iter() {
                player.send_velocity_changes();
            }
            world.entity_tracker.update_all(&world);
        })
        .await?;
        let t_be = std::time::Instant::now();
        let block_entity_count = self.tick_block_entities(server, active_chunks).await?;
        let block_entity_elapsed = t_be.elapsed();

        self.run_shared_gameplay(|world| {
            world
                .level
                .chunk_loading
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .send_change();

            if let Some(ref fight_mutex) = world.dragon_fight {
                dragon_fight::DragonFight::tick(fight_mutex, &world);
            }
        })
        .await?;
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
        self.encoded_chunk_cache.clear();
        if server.advanced_config.world.region_tick_scheduler {
            self.maintain_regions().await?;
            let players = players.to_vec();
            if push_entities {
                self.run_player_interactions(players.clone(), |_, player| player.push_entities())
                    .await?;
            }
            self.run_player_interactions(players, touch_entities)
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
        let mut pending: Vec<_> = players
            .into_iter()
            .enumerate()
            .filter(|(_, player)| {
                Arc::ptr_eq(&player.world(), self) && !player.get_entity().is_removed()
            })
            .collect();
        let work = Arc::new(work);
        while !pending.is_empty() {
            let items = pending
                .into_iter()
                .map(|item| (self.player_interaction_regions(&item.1), item))
                .collect();
            let work = work.clone();
            pending = self
                .run_region_groups(items, move |world, context, mut players| {
                    players.sort_unstable_by_key(|(index, _)| *index);
                    let mut retry = Vec::new();
                    for (index, player) in players {
                        if !Arc::ptr_eq(&player.world(), world) || player.get_entity().is_removed()
                        {
                            continue;
                        }
                        if world
                            .player_interaction_regions(&player)
                            .iter()
                            .any(|&route| !context.contains_route(route))
                        {
                            retry.push((index, player));
                            continue;
                        }
                        let route =
                            world.published_member_route(player.get_entity().region_member())?;
                        context.with_region(route, || work(world, &player))?;
                    }
                    Ok(retry)
                })
                .await?
                .into_iter()
                .flatten()
                .collect();
        }
        Ok(())
    }

    fn published_member_route(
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
        let area = super::player_touch::pickup_area(player);
        let mut routes: rustc_hash::FxHashMap<_, _> = self
            .regions_in_box(area)
            .into_iter()
            .map(|route| (route.id, route))
            .collect();
        if let Some(route) = self
            .regions()
            .published_region_for_member(player.get_entity().region_member())
        {
            routes.insert(route.id, route);
        }
        routes.into_values().collect()
    }

    async fn tick_entities(
        self: &Arc<Self>,
        server: &Arc<Server>,
        players: &[Arc<crate::entity::player::Player>],
    ) -> Result<(usize, Arc<FxHashSet<Vector2<i32>>>), super::region::RegionAccessError> {
        self.maintain_regions().await?;
        let planning_server = server.clone();
        let planning_players = players.to_vec();
        let plan = Arc::new(
            self.run_simulation(move |world| {
                world.prepare_entity_ticks(&planning_server, &planning_players)
            })
            .await?,
        );
        let regional = server.advanced_config.world.region_tick_scheduler;
        let batches = plan.islands.as_ref().map_or_else(
            || vec![(0..plan.tickable.len()).collect()],
            |islands| islands.islands.clone(),
        );
        let deferred: Vec<usize> = if regional {
            self.tick_entity_groups(plan.clone(), batches, server.clone())
                .await?
        } else {
            let executing = plan.clone();
            let ticking_server = server.clone();
            self.run_simulation(move |world| {
                let results: Result<Vec<_>, _> = batches
                    .par_iter()
                    .with_max_len(1)
                    .map(|batch| world.tick_entity_batch(&executing, batch, &ticking_server, None))
                    .collect();
                results.map(|results| results.into_iter().flatten().collect())
            })
            .await??
        };
        let finishing = plan.clone();
        if regional
            && (!deferred.is_empty()
                || plan.islands.is_some()
                    && plan
                        .tickable
                        .iter()
                        .any(|(index, _)| plan.entities[*index].get_entity().has_passengers()))
        {
            self.run_region_groups(
                vec![(self.regions().routes(), deferred)],
                move |world, context, deferred| {
                    world.finish_entity_ticks(
                        &finishing,
                        deferred.into_iter().flatten().collect(),
                        Some(&context),
                    )
                },
            )
            .await?;
        } else {
            self.run_simulation(move |world| world.finish_entity_ticks(&finishing, deferred, None))
                .await??;
        }
        Ok((plan.entity_count, plan.active_chunks.clone()))
    }

    async fn tick_entity_groups(
        self: &Arc<Self>,
        plan: Arc<EntityTicks>,
        batches: Vec<Vec<usize>>,
        server: Arc<Server>,
    ) -> Result<Vec<usize>, super::region::RegionAccessError> {
        let mut pending = batches;
        let mut deferred = Vec::new();
        let mut first = true;
        while !pending.is_empty() {
            let work = pending
                .into_iter()
                .filter(|batch| !batch.is_empty())
                .map(|batch| {
                    let routes = if first {
                        self.entity_tick_regions(&plan, &batch)
                    } else {
                        self.current_entity_tick_regions(&plan, &batch, &server)
                    };
                    (routes, batch)
                })
                .collect();
            let executing = plan.clone();
            let ticking_server = server.clone();
            let results = self
                .run_region_groups(work, move |world, context, batches| {
                    let mut indices: Vec<_> = batches.into_iter().flatten().collect();
                    indices.sort_unstable();
                    let required =
                        world.recheck_entity_tick_regions(&executing, &indices, &ticking_server);
                    if required.iter().any(|&route| !context.contains_route(route)) {
                        return Ok((Vec::new(), indices));
                    }
                    world
                        .tick_entity_batch(&executing, &indices, &ticking_server, Some(&context))
                        .map(|deferred| (deferred, Vec::new()))
                })
                .await?;
            pending = Vec::new();
            for (finished, retry) in results {
                deferred.extend(finished);
                if !retry.is_empty() {
                    pending.push(retry);
                }
            }
            first = false;
        }
        Ok(deferred)
    }

    fn entity_tick_regions(
        &self,
        plan: &EntityTicks,
        indices: &[usize],
    ) -> Vec<pumpkin_scheduler::RegionRoute> {
        let Some(reaches) = plan.reaches.as_ref().filter(|_| plan.islands.is_some()) else {
            return self.regions().routes();
        };
        let mut routes = rustc_hash::FxHashMap::default();
        for &index in indices {
            let reach = &reaches[index];
            if reach.global {
                return self.regions().routes();
            }
            let mut area = reach
                .body
                .minmax(&reach.entities)
                .minmax(&reach.players)
                .minmax(&reach.block_reads);
            if let Some(writes) = reach.block_writes {
                area = area.minmax(&writes);
            }
            for route in self.regions_in_box(area) {
                routes.insert(route.id, route);
            }
            let entity = plan.entity(index).get_entity();
            if let Some(route) = self
                .regions()
                .published_region_for_member(entity.region_member())
            {
                routes.insert(route.id, route);
            }
            for &id in &reach.links {
                if let Some(entity) = self.get_entity_by_id(id)
                    && let Some(route) = self
                        .regions()
                        .published_region_for_member(entity.get_entity().region_member())
                {
                    routes.insert(route.id, route);
                }
            }
        }
        routes.into_values().collect()
    }

    fn recheck_entity_tick_regions(
        &self,
        plan: &EntityTicks,
        indices: &[usize],
        server: &Server,
    ) -> Vec<pumpkin_scheduler::RegionRoute> {
        let routes = self.entity_tick_regions(plan, indices);
        if routes.iter().all(|route| {
            self.regions().owner(*route).is_ok_and(|owner| {
                plan.owner_versions.get(&route.id)
                    == Some(&(route.generation, owner.completed_operations()))
            })
        }) {
            return routes;
        }
        self.current_entity_tick_regions(plan, indices, server)
    }

    fn current_entity_tick_regions(
        &self,
        plan: &EntityTicks,
        indices: &[usize],
        server: &Server,
    ) -> Vec<pumpkin_scheduler::RegionRoute> {
        if plan.islands.is_none() {
            return self.regions().routes();
        }
        let mut routes = rustc_hash::FxHashMap::default();
        for &index in indices {
            let entity = plan.entity(index);
            if entity.get_entity().is_removed()
                || entity.get_entity().world.load().uuid != self.uuid
            {
                continue;
            }
            let report = entity_islands::EntityReach::of(
                entity.as_ref(),
                &server.advanced_config.world.entity_islands,
            );
            let Some(reach) =
                entity_islands::resolve(vec![report], &server.advanced_config.world.entity_islands)
                    .and_then(|mut reaches| reaches.pop())
            else {
                return self.regions().routes();
            };
            if reach.global {
                return self.regions().routes();
            }
            let mut area = reach
                .body
                .minmax(&reach.entities)
                .minmax(&reach.players)
                .minmax(&reach.block_reads);
            if let Some(writes) = reach.block_writes {
                area = area.minmax(&writes);
            }
            for route in self.regions_in_box(area) {
                routes.insert(route.id, route);
            }
            let linked = self.get_all_at_box(&reach.entities.minmax(&reach.players));
            for base in std::iter::once(entity.clone()).chain(linked).chain(
                reach
                    .links
                    .into_iter()
                    .filter_map(|id| self.get_entity_by_id(id)),
            ) {
                if let Some(route) = self
                    .regions()
                    .published_region_for_member(base.get_entity().region_member())
                {
                    routes.insert(route.id, route);
                }
            }
        }
        routes.into_values().collect()
    }

    fn tick_entity_batch(
        self: &Arc<Self>,
        plan: &EntityTicks,
        indices: &[usize],
        server: &Arc<Server>,
        context: Option<&pumpkin_scheduler::RegionContext>,
    ) -> Result<Vec<usize>, pumpkin_scheduler::SchedulerError> {
        let _scope = EntityTickScope;
        let audited = plan.islands.is_some();
        let mut deferred = Vec::new();
        let ticking = std::cell::OnceCell::new();
        for &index in indices {
            let entity = plan.entity(index);
            let base = entity.get_entity();
            if base.is_removed() || base.world.load().uuid != self.uuid {
                continue;
            }
            let mut operation = || {
                order::set_entity_order(Some(
                    plan.first_order + index as u64 * order::ORDERS_PER_ENTITY,
                ));
                if !base.entity_type.allowed_in_peaceful
                    && entity.get_mob().is_some()
                    && self.level_info.load().difficulty == Difficulty::Peaceful
                {
                    if audited {
                        deferred.push(index);
                    } else {
                        self.discard_peaceful_tick(entity.as_ref());
                    }
                    return;
                }
                if !audited
                    && base.get_vehicle().is_some_and(|vehicle| {
                        let ticks_passengers =
                            vehicle.get_player().is_none() || vehicle.is_passenger();
                        let vehicle = vehicle.get_entity();
                        ticks_passengers
                            && !vehicle.is_removed()
                            && vehicle.has_passenger(base.entity_id)
                    })
                {
                    return;
                }
                #[cfg(debug_assertions)]
                if context.is_none()
                    && let Some(islands) = &plan.islands
                {
                    entity_islands::enter(islands, base.entity_id);
                }
                tick_entity(entity.as_ref(), server);
                if !audited && !base.is_removed() && base.has_passengers() {
                    let ticking = ticking.get_or_init(|| {
                        plan.tickable
                            .iter()
                            .map(|(index, _)| plan.entities[*index].get_entity().entity_id)
                            .collect()
                    });
                    tick_passengers(entity.as_ref(), ticking, server);
                }
            };
            if let Some(context) = context {
                let route = self.published_member_route(base.region_member())?;
                context.with_region(route, operation)?;
            } else {
                operation();
            }
        }
        order::set_entity_order(None);
        #[cfg(debug_assertions)]
        entity_islands::leave();
        Ok(deferred)
    }

    fn discard_peaceful_tick(&self, entity: &dyn EntityBase) {
        if self.discard_entity(entity) {
            let base = entity.get_entity();
            base.tick_count.fetch_add(1, Relaxed);
            base.tick_leash(entity);
            base.remove_leash();
        }
    }

    fn finish_entity_ticks(
        &self,
        plan: &EntityTicks,
        mut deferred: Vec<usize>,
        context: Option<&pumpkin_scheduler::RegionContext>,
    ) -> Result<(), pumpkin_scheduler::SchedulerError> {
        let _scope = EntityTickScope;
        deferred.sort_unstable();
        for index in deferred {
            let entity = plan.entity(index);
            if entity.get_entity().is_removed()
                || entity.get_entity().world.load().uuid != self.uuid
            {
                continue;
            }
            let operation = || {
                order::set_entity_order(Some(
                    plan.first_order + index as u64 * order::ORDERS_PER_ENTITY,
                ));
                self.discard_peaceful_tick(entity.as_ref());
            };
            if let Some(context) = context {
                let route = self.published_member_route(entity.get_entity().region_member())?;
                context.with_region(route, operation)?;
            } else {
                operation();
            }
        }
        order::set_entity_order(None);
        if plan.islands.is_some() {
            for (index, _) in &plan.tickable {
                let entity = &plan.entities[*index];
                if !entity.get_entity().is_removed()
                    && entity.get_entity().world.load().uuid == self.uuid
                    && !entity.is_passenger()
                    && entity.get_entity().has_passengers()
                {
                    let operation = || crate::entity::ride_tick_riders(entity.as_ref());
                    if let Some(context) = context {
                        let route =
                            self.published_member_route(entity.get_entity().region_member())?;
                        context.with_region(route, operation)?;
                    } else {
                        operation();
                    }
                }
            }
        }
        self.order_tick_spawns();
        Ok(())
    }

    #[expect(
        clippy::too_many_lines,
        reason = "entity reach planning and ordered ticks share the same snapshot"
    )]
    fn prepare_entity_ticks(
        self: &Arc<Self>,
        server: &Arc<Server>,
        players: &[Arc<crate::entity::player::Player>],
    ) -> EntityTicks {
        let owner_versions = if server.advanced_config.world.region_tick_scheduler {
            self.regions()
                .routes()
                .into_iter()
                .filter_map(|route| {
                    self.regions()
                        .owner(route)
                        .ok()
                        .map(|owner| (route.id, (route.generation, owner.completed_operations())))
                })
                .collect()
        } else {
            rustc_hash::FxHashMap::default()
        };
        let entities_to_tick = self.entities.load_full();
        let entity_count = entities_to_tick.len();
        let active_chunks = self
            .active_chunks
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let level_for_entities = self.level.clone();

        let tickable: Vec<_> = entities_to_tick
            .par_iter()
            .enumerate()
            .filter_map(|(index, entity)| {
                let entity_chunk = entity.get_entity().chunk_pos.load();
                if !active_chunks.contains(&entity_chunk) {
                    return None;
                }
                if !level_for_entities.is_chunk_loaded(&entity_chunk) {
                    return None;
                }
                Some((index, entity_chunk))
            })
            .collect();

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
                    || base.has_vehicle()
            })
        };
        // Discarding a mob can dismount riders and release a leash at a saved position.
        // Entities that can affect each other tick in list order; separate islands run in
        // parallel.
        let islands_config = &server.advanced_config.world.entity_islands;
        let plan_islands = !needs_ordered_entity_ticks
            && !entity_islands::plugins_observe_entity_ticks(server)
            && self
                .island_schedule
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .should_plan(tickable.len());
        let mut tick_reaches = None;
        let islands = if plan_islands {
            let islands = (|| {
                let reports: Vec<_> = tickable
                    .par_iter()
                    .map(|(index, _)| {
                        entity_islands::EntityReach::of(
                            entities_to_tick[*index].as_ref(),
                            islands_config,
                        )
                    })
                    .collect();
                let block_write_checks: Vec<_> = reports
                    .iter()
                    .zip(&tickable)
                    .map(|(report, (index, _))| {
                        report.block_write_check(entities_to_tick[*index].as_ref())
                    })
                    .collect();
                let mut reaches = entity_islands::resolve(reports, islands_config)?;
                entity_islands::prune_block_writes(self, &mut reaches, &block_write_checks)?;
                let nodes: Vec<_> = tickable
                    .iter()
                    .map(|(index, _)| entities_to_tick[*index].get_entity().entity_id)
                    .zip(reaches)
                    .collect();
                let ticking: FxHashSet<i32> = nodes.iter().map(|(id, _)| *id).collect();
                let idle_entities: Vec<_> = entities_to_tick
                    .iter()
                    .map(|entity| entity.get_entity())
                    .filter(|entity| !ticking.contains(&entity.entity_id))
                    .map(|entity| (entity.entity_id, entity.bounding_box.load()))
                    .collect();
                // Includes the vehicle, like the pickup area.
                let player_bodies: Vec<_> = players
                    .iter()
                    .map(|player| (player.get_entity().entity_id, pickup_body(player).0))
                    .collect();
                let mut islands =
                    entity_islands::partition(&nodes, &idle_entities, &player_bodies)?;
                tick_reaches = Some(nodes.into_iter().map(|(_, reach)| reach).collect());
                // Start the largest islands first.
                islands
                    .islands
                    .sort_by_key(|island| std::cmp::Reverse(island.len()));
                Some(islands)
            })();
            let parallel = self
                .island_schedule
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .record_plan(islands.as_ref().map_or(tickable.len(), |islands| {
                    islands.islands.first().map_or(0, Vec::len)
                }));
            islands.filter(|_| parallel)
        } else {
            None
        };
        let first_order = self.level.reserve_entity_tick_orders(tickable.len());
        EntityTicks {
            entities: entities_to_tick,
            tickable,
            entity_count,
            active_chunks,
            islands,
            reaches: tick_reaches,
            first_order,
            owner_versions,
        }
    }

    async fn tick_block_entities(
        self: &Arc<Self>,
        server: &Server,
        active_chunks: Arc<FxHashSet<Vector2<i32>>>,
    ) -> Result<usize, super::region::RegionAccessError> {
        let world = self.clone();
        let block_entities = server
            .simulation_executor
            .run_single_threaded(move || {
                let mut block_entities: Vec<Arc<dyn BlockEntity>> = Vec::new();
                if world.block_entities.len() < active_chunks.len() {
                    for chunk_block_entities in &world.block_entities {
                        if active_chunks.contains(chunk_block_entities.key()) {
                            block_entities.extend(chunk_block_entities.values().cloned());
                        }
                    }
                } else {
                    for chunk_pos in active_chunks.iter() {
                        if let Some(chunk_block_entities) = world.block_entities.get(chunk_pos) {
                            block_entities.extend(chunk_block_entities.values().cloned());
                        }
                    }
                }
                block_entities
            })
            .await?;
        let block_entity_count = block_entities.len();

        self.run_region_batches(
            block_entities.clone(),
            |be| be.get_position().chunk_and_chunk_relative_position().0,
            |world, be| be.tick(world),
        )
        .await?;
        // Comparator updates land after every block entity has finished this phase.
        self.run_shared_gameplay(move |world| {
            world.flush_comparator_updates(&block_entities);
            world.flush_dirty_block_entities(&block_entities);
            if world.level.chunk_save_hook.load().is_none() {
                world.attach_level_hooks();
            }
        })
        .await?;
        Ok(block_entity_count)
    }
}

#[cfg(test)]
mod tests {
    use crate::entity::{Entity, EntityBase, ai::test_support, passive::cow::CowEntity};
    use pumpkin_data::{dimension::Dimension, entity::EntityType};
    use pumpkin_util::math::{vector2::Vector2, vector3::Vector3};
    use pumpkin_world::chunk::ChunkData;
    use std::sync::{Arc, atomic::Ordering};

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
        world.apply_chunk_ticks(ticks).await?;
        for (before, owner) in owners {
            assert_eq!(owner.completed_operations(), before + 1);
        }
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn regional_entity_ticks_visit_each_entity_once() -> Result<(), Box<dyn std::error::Error>>
    {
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
        world.tick_entities(&server, &[]).await?;
        for cow in cows {
            assert_eq!(cow.get_entity().tick_count.load(Ordering::Relaxed), 1);
        }
        let routes = world.regions().routes();
        assert_eq!(routes.len(), 2);
        for route in routes {
            assert!(world.regions().owner(route)?.completed_operations() > 0);
        }
        server.shutdown().await;
        Ok(())
    }
}
