//! This module decides which entities can tick together and which turns
//! have to wait for an earlier entity to finish.
//!
//! On a busy server, most of the entities in a world can be in one region.
//! A farm near spawn, for example, might account for more entities than all
//! the other active chunks combined. Assigning one worker to each region
//! would leave that worker ticking the entire farm while the others sat idle.
//!
//! # Entity islands
//!
//! When there is enough work in a region, the server tries to divide its
//! entities into [islands](crate::world::entity_islands). An island groups
//! entities whose actions could affect one another during this tick. The
//! entities in an island tick in world list order. Separate islands can run
//! on different workers while the region stays locked.
//!
//! Two groups of mobs at opposite ends of a farm may be able to tick
//! independently. A mob that can interact with both groups can join them
//! into a single island. Finding these connections also costs time, so
//! small regions usually tick their entities in order on one worker.
//!
//! # Choosing the regions for a turn
//!
//! An entity's position tells us where its turn starts. Its movement,
//! targets, passengers, and interactions with blocks determine how far the
//! effects of that turn can reach. A vehicle and its passengers tick together,
//! so the server needs access to the regions reached by the riders as well.
//!
//! An earlier entity might push the next one or attach a leash to it. If
//! the next turn now needs another region, the worker leaves that turn and
//! the rest of its island for the scheduler to run in order. The other
//! islands can finish without repeating any of their work.
//!
//! Some operations, such as a command that can change blocks anywhere in
//! the world, have no useful local bound. The server finishes the preceding
//! batches and acquires all regions before running that operation.

use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicUsize, Ordering},
    },
};

use arc_swap::ArcSwapOption;
use pumpkin_data::entity::EntityType;
use pumpkin_scheduler::{RegionContext, RegionRoute, RegionScheduler, SchedulerError};
use pumpkin_util::math::vector2::Vector2;
use pumpkin_world::{chunk_system::ChunkPos, region::RegionChunkRoutes};
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};

use super::{EntityTickScope, EntityTicks, Server, World, entity_islands};
use crate::{
    entity::{DelayedLeash, EntityBase, r#type::self_and_passengers},
    world::{entities::EntitySnapshot, region::RegionAccessError},
};

/// Selects the action to perform for each turn in an [`EntityGroup`].
///
/// A change to Peaceful difficulty can leave mobs to discard after the
/// other entities have ticked. Those removals need the same region checks
/// as an ordinary turn.
#[derive(Clone, Copy)]
pub(super) enum EntityPhase {
    Tick,
    Discard,
}

/// Consecutive turns in the entity list that need the same set of regions.
///
/// A batch that requires the whole world separates the groups on either
/// side of it. Running a later group first could change what the batch sees.
struct EntityBatch {
    // None requests all regions in the world.
    regions: Option<Vec<RegionRoute>>,
    indices: Vec<usize>,
}

// For small groups the cost of finding interactions can exceed the cost of ticking them.
const MIN_ENTITIES_PER_REGION: usize = 64;

/// Returns whether a region has enough of the world's work to justify planning islands.
///
/// The dependency scan and the island planner use the same cutoff. Splitting
/// the scan into smaller jobs has little benefit when the region will run
/// all of its turns on a single worker.
const fn should_split_region(count: usize, total: usize, workers: usize) -> bool {
    workers > 1
        && count >= MIN_ENTITIES_PER_REGION
        && (count > total / 2 || count * workers > total * 2)
}

pub(super) type IslandSchedule = Arc<Mutex<entity_islands::Schedule>>;

/// The active entities assigned to one region, in world list order.
///
/// Use `indices` with the [`EntityTicks`] that supplied the active list.
/// The scheduler identifies the region to acquire before running the turns.
/// An entity may still need access to other regions when its turn comes.
pub(super) struct RegionTurns {
    // Each region remembers when to try again after finding one large island.
    // The islands themselves depend on current positions and links.
    pub(super) island_schedule: Option<IslandSchedule>,
    pub(super) scheduler: Arc<RegionScheduler<()>>,
    pub(super) indices: Vec<usize>,
}

/// Chunks to check for block entities after tracking, in tick order.
/// Keep positions here because a callback can replace a block entity.
pub(super) struct BlockEntityChunks {
    pub(super) loaded: Arc<[ChunkPos]>,
    pub(super) by_route: FxHashMap<RegionRoute, Vec<ChunkPos>>,
}

/// Groups active entities by their current region.
///
/// A target or a vehicle can change without changing the entity list,
/// so callers still check what each entity can reach before its turn.
/// Chunk loads can change independently of the entities and their regions.
pub(in crate::world) struct EntityRegions {
    pub(super) revision: u64,
    entities: Weak<EntitySnapshot>,
    active: Vec<usize>,
    // This index stays valid only while the active list is unchanged.
    check_first: AtomicUsize,
    pub(super) chunk_routes: Arc<RegionChunkRoutes>,
    chunks: ArcSwapOption<BlockEntityChunks>,
    pub(super) groups: Vec<RegionTurns>,
    pub(super) by_route: FxHashMap<RegionRoute, usize>,
}

impl EntityRegions {
    /// A retry can finish the remaining islands under different owners.
    /// The original groups include the islands that completed before the retry.
    pub(super) fn order_spawns(&self, world: &World, plan: &EntityTicks, routes: &[RegionRoute]) {
        plan.order_spawns(world, |index| {
            routes.iter().any(|route| {
                self.by_route
                    .get(route)
                    .is_some_and(|&group| self.groups[group].indices.binary_search(&index).is_ok())
            })
        });
    }

    /// Each worker asks for the loaded chunks after its entity callbacks.
    /// A load invalidates the grouping even if the region boundaries stayed
    /// the same. Workers with the same list can reuse the result.
    pub(super) fn block_entity_chunks(
        &self,
        world: &World,
        plan: &EntityTicks,
    ) -> Arc<BlockEntityChunks> {
        let loaded = world.level.loaded_active_chunks(&plan.active_chunks.area);
        if let Some(saved) = self.chunks.load().as_ref()
            && Arc::ptr_eq(&saved.loaded, &loaded)
        {
            return saved.clone();
        }
        let mut by_route = FxHashMap::default();
        for &chunk in loaded.iter() {
            if let Some(route) = self.chunk_routes.region_at(chunk) {
                by_route.entry(route).or_insert_with(Vec::new).push(chunk);
            }
        }
        let chunks = Arc::new(BlockEntityChunks { loaded, by_route });
        self.chunks.store(Some(chunks.clone()));
        chunks
    }

    pub(super) fn check_first_on_retry(&self, index: usize) {
        self.check_first.store(index, Ordering::Relaxed);
    }

    /// Recheck the entity that blocked local ticks before scanning every region again.
    /// Passengers, commands and fuses can change independently of the region map.
    pub(super) fn for_local_turns(
        world: &World,
        plan: &EntityTicks,
        server: &Server,
    ) -> Option<Arc<Self>> {
        let regions = Self::get(world, plan)?;
        let index = regions.check_first.load(Ordering::Relaxed);
        if index != usize::MAX {
            let entity = plan.entity(index);
            if world.can_tick_entity(plan, entity)
                && world.entity_tick_regions(plan, entity, server).is_none()
            {
                return None;
            }
            regions.check_first.store(usize::MAX, Ordering::Relaxed);
        }
        Some(regions)
    }

    /// Finds or builds the grouping for `plan`.
    ///
    /// Returns `None` if a required region is unavailable or the map changes
    /// during collection. The caller can still run the turns through the
    /// ordered path.
    pub(super) fn get(world: &World, plan: &EntityTicks) -> Option<Arc<Self>> {
        let directory = world.regions();
        let revision = directory.revision();
        let mut cache = world
            .entity_regions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let active = plan.tickable.iter().map(|&(index, _)| index);
        if let Some(saved) = &*cache
            && saved.revision == revision
            && std::ptr::eq(saved.entities.as_ptr(), Arc::as_ptr(&plan.entities))
            && active.clone().eq(saved.active.iter().copied())
        {
            return Some(saved.clone());
        }
        let mut groups = FxHashMap::default();
        for index in 0..plan.tickable.len() {
            let member = plan.entity(index).get_entity().region_member();
            let route = directory.published_region_for_member(member)?;
            groups.entry(route).or_insert_with(Vec::new).push(index);
        }
        let groups: Vec<RegionTurns> = groups
            .into_iter()
            .map(|(route, indices)| {
                Some(RegionTurns {
                    island_schedule: (indices.len() >= MIN_ENTITIES_PER_REGION)
                        .then(IslandSchedule::default),
                    scheduler: directory.scheduler(route).ok()?,
                    indices,
                })
            })
            .collect::<Option<_>>()?;
        let chunk_routes = directory.tick_route_snapshot();
        if directory.revision() != revision {
            return None;
        }
        let saved = Arc::new(Self {
            chunk_routes,
            chunks: ArcSwapOption::empty(),
            revision,
            entities: Arc::downgrade(&plan.entities),
            active: active.collect(),
            check_first: AtomicUsize::new(usize::MAX),
            by_route: groups
                .iter()
                .enumerate()
                .map(|(i, group)| (group.scheduler.route(), i))
                .collect(),
            groups,
        });
        *cache = Some(saved.clone());
        Some(saved)
    }
}

impl EntityTicks {
    pub(super) fn should_split(&self, count: usize) -> bool {
        self.allow_islands
            && should_split_region(count, self.tickable.len(), rayon::current_num_threads())
    }

    /// Ticks the entities covered by `context` and returns the unstarted turns
    /// in world list order.
    ///
    /// Waits for every island worker to finish before returning. The caller
    /// can then release the region and retry just the returned indices.
    pub(super) fn tick_local(
        &self,
        world: &Arc<World>,
        context: &RegionContext,
        server: &Arc<Server>,
        indices: &[usize],
        island_schedule: Option<&IslandSchedule>,
        first_turn_revision: Option<u64>,
    ) -> Result<Vec<usize>, SchedulerError> {
        let directory = world.regions();
        let revision = directory.revision();
        let planned_high_visibility =
            pumpkin_inventory::entity_equipment::has_high_mob_visibility_equipped();
        let islands = island_schedule
            .filter(|_| {
                self.should_split(indices.len())
                    && Arc::ptr_eq(&world.entities.load(), &self.entities)
                    && !indices.iter().any(|&i| {
                        self.entity(i).get_entity().entity_type
                            == &EntityType::COMMAND_BLOCK_MINECART
                    })
            })
            .and_then(|island_schedule| {
                let local: Vec<_> = indices.iter().map(|&i| self.tickable[i]).collect();
                world.plan_entity_islands(
                    &server.plugin_manager,
                    &server.advanced_config.world.entity_islands,
                    &world.players.load(),
                    &self.entities,
                    &local,
                    island_schedule,
                )
            });
        // The island planner has checked the first turn of each island under
        // this reservation. With no other region, these turns cannot need
        // additional owners unless the region map changes.
        if islands.is_some()
            && (directory.revision() != revision
                || !Arc::ptr_eq(&world.entities.load(), &self.entities))
        {
            return Ok(indices.to_vec());
        }
        let first_turn_local = if islands.is_some() {
            directory.is_only_region(context.route())
        } else {
            first_turn_revision == Some(revision) && !directory.needs_maintenance()
        };
        let run = |turns: &[usize]| {
            let _scope = EntityTickScope;
            // An island indexes the region's list. A serial turn already has world indices.
            let index_of = |i: usize| if islands.is_some() { indices[i] } else { i };
            for (offset, &slot) in turns.iter().enumerate() {
                let index = index_of(slot);
                let entity = self.entity(index);
                if !world.can_tick_entity(self, entity) {
                    continue;
                }
                // An earlier turn can change a target, passenger or velocity.
                // Leave the rest of this island for the regions it now needs.
                let remaining = || {
                    turns[offset..]
                        .iter()
                        .copied()
                        .map(index_of)
                        .collect::<Vec<_>>()
                };
                let planned = first_turn_local
                    && offset == 0
                    && directory.revision() == revision
                    && Arc::ptr_eq(&world.entities.load(), &self.entities)
                    && !entity.get_entity().has_passengers();
                if !planned
                    && world
                        .entity_routes_except(self, entity, server, Some(context.route()))
                        .is_none_or(|routes| {
                            routes.iter().any(|&route| !context.contains_route(route))
                        })
                {
                    return Ok::<_, SchedulerError>(remaining());
                }
                #[cfg(debug_assertions)]
                if let Some(islands) = &islands {
                    entity_islands::enter(islands, entity.get_entity().entity_id);
                }
                let turn = if islands.is_some() {
                    super::super::EntityTurn::Island(context)
                } else {
                    super::super::EntityTurn::Region(context)
                };
                if !world.tick_entity_turn(self, index, server, Some(turn))? {
                    return Ok(remaining());
                }
            }
            Ok(Vec::new())
        };
        let Some(islands) = &islands else {
            return run(indices);
        };
        let mut pending = islands
            .islands
            .par_iter()
            .with_max_len(1)
            .map(|island| {
                let _vis_cap = (!planned_high_visibility)
                    .then(crate::entity::ai::target_predicate::ParallelVisibilityCapGuard::enter);
                run(island)
            })
            .try_reduce(Vec::new, |mut left, right| {
                left.extend(right);
                Ok(left)
            })?;
        pending.sort_unstable();
        Ok(pending)
    }
}

/// Runs batches from the same entity list for one phase of the tick.
///
/// Use [`Self::run_local`] to try independent regions without waiting for a
/// busy one. [`Self::run`] handles batches once the scheduler has acquired
/// the regions they need.
struct EntityGroup {
    plan: Arc<EntityTicks>,
    server: Arc<Server>,
    phase: EntityPhase,
    local: bool,
}

impl EntityGroup {
    /// Run independent regions in one simulation job. Return the turns that
    /// need to wait for a busy region or lock several regions together.
    fn run_local(
        &self,
        world: &Arc<World>,
        pending: Vec<usize>,
    ) -> Result<Vec<usize>, SchedulerError> {
        let Some(regions) = EntityRegions::for_local_turns(world, &self.plan, &self.server) else {
            return Ok(pending);
        };
        let batches = &regions.groups;
        // If an early turn can affect another region, neither region may run
        // ahead of it. A world-wide turn keeps the whole list in order.
        let shared = batches
            .par_iter()
            .try_fold(FxHashSet::default, |mut shared, batch| {
                let route = batch.scheduler.route();
                for &index in &batch.indices {
                    let entity = self.plan.entity(index);
                    if !world.can_tick_entity(&self.plan, entity) {
                        continue;
                    }
                    let routes = world.entity_tick_regions(&self.plan, entity, &self.server)?;
                    if routes.as_slice() != [route] {
                        shared.insert(route.id);
                        shared.extend(routes.into_iter().map(|other| other.id));
                    }
                }
                Some(shared)
            })
            .try_reduce(FxHashSet::default, |mut left, right| {
                left.extend(right);
                Some(left)
            });
        let Some(shared) = shared else {
            return Ok(pending);
        };

        let results: Vec<_> = batches
            .par_iter()
            .map(|batch| {
                let route = batch.scheduler.route();
                if shared.contains(&route.id) {
                    return Ok(batch.indices.clone());
                }
                // A panic in one region must not cancel the other regions in this job.
                catch_unwind(AssertUnwindSafe(|| {
                    RegionContext::with_optional(None, || {
                        match batch.scheduler.owner().try_run(|context| {
                            self.plan.tick_local(
                                world,
                                context,
                                &self.server,
                                &batch.indices,
                                batch.island_schedule.as_ref(),
                                None,
                            )
                        }) {
                            Ok(Some(result)) => result,
                            Ok(None)
                            | Err(SchedulerError::Stopped | SchedulerError::StaleRegion { .. }) => {
                                Ok(batch.indices.clone())
                            }
                            Err(error) => Err(error),
                        }
                    })
                }))
                .unwrap_or_else(|_| Err(SchedulerError::Backend("CPU job panicked".into())))
            })
            .collect();
        let mut retry = Vec::new();
        for result in results {
            retry.extend(result?);
        }
        retry.sort_unstable();
        Ok(retry)
    }

    fn run(
        &self,
        world: &Arc<World>,
        context: &RegionContext,
        groups: Vec<Vec<usize>>,
    ) -> Result<Vec<Vec<usize>>, SchedulerError> {
        if !self.local
            && world
                .regions()
                .routes()
                .iter()
                .any(|&route| !context.contains_route(route))
        {
            return Ok(groups);
        }
        let pending = self.run_indices(world, context, groups.into_iter().flatten())?;
        Ok(if pending.is_empty() {
            Vec::new()
        } else {
            vec![pending]
        })
    }

    fn run_indices(
        &self,
        world: &Arc<World>,
        context: &RegionContext,
        mut indices: impl Iterator<Item = usize>,
    ) -> Result<Vec<usize>, SchedulerError> {
        let _scope = EntityTickScope;
        while let Some(index) = indices.next() {
            let entity = self.plan.entity(index);
            if !world.can_tick_entity(&self.plan, entity) {
                continue;
            }
            // Earlier turns can change the vehicle, target or velocity. Check
            // before each turn and keep the unstarted suffix in list order.
            if self.local
                && world
                    .entity_tick_regions(&self.plan, entity, &self.server)
                    .is_none_or(|routes| routes.iter().any(|&route| !context.contains_route(route)))
            {
                return Ok(std::iter::once(index).chain(indices).collect());
            }
            let turn = super::super::EntityTurn::Region(context);
            let started = match self.phase {
                EntityPhase::Tick => {
                    world.tick_entity_turn(&self.plan, index, &self.server, Some(turn))?
                }
                EntityPhase::Discard => turn
                    .start(world, entity.get_entity().region_member(), || {
                        self.plan.set_order(index);
                        world.discard_peaceful_tick(entity.as_ref());
                    })?
                    .is_some(),
            };
            if !started {
                return Ok(std::iter::once(index).chain(indices).collect());
            }
        }
        Ok(Vec::new())
    }
}

impl World {
    // ASYNC: Split turns can use published routes while another region is busy.
    // Reach includes both ends of a pending move.
    pub(super) async fn publish_tick_members(
        &self,
        plan: &EntityTicks,
        pending: &[usize],
    ) -> Result<(), SchedulerError> {
        if !self.regions().needs_maintenance() {
            return Ok(());
        }
        if plan.active_chunks.deferred.is_none() {
            return self.maintain_regions().await;
        }
        self.try_maintain_regions()?;
        if pending.iter().any(|&index| {
            let entity = plan.entity(index);
            self.can_tick_entity(plan, entity)
                && self
                    .regions()
                    .published_region_for_member(entity.get_entity().region_member())
                    .is_none()
        }) {
            self.maintain_regions().await?;
        }
        Ok(())
    }

    // ASYNC: Release the current group before waiting for a moved entity's new region.
    pub(super) async fn tick_entity_groups(
        self: &Arc<Self>,
        plan: Arc<EntityTicks>,
        server: Arc<Server>,
    ) -> Result<(), RegionAccessError> {
        if plan.tickable.is_empty() {
            return Ok(());
        }
        let mut pending = (0..plan.tickable.len()).collect::<Vec<_>>();
        self.publish_tick_members(&plan, &pending).await?;
        if !plan.ordered_callbacks
            && RegionContext::current().is_none()
            && (self.regions().has_multiple_regions()
                || (plan.allow_islands && pending.len() >= MIN_ENTITIES_PER_REGION))
        {
            let group = EntityGroup {
                plan: plan.clone(),
                server: server.clone(),
                phase: EntityPhase::Tick,
                local: true,
            };
            pending = self
                .run_simulation(move |world| group.run_local(&world, pending))
                .await??;
            if !pending.is_empty() {
                self.publish_tick_members(&plan, &pending).await?;
            }
        }
        self.run_entity_phase(&plan, &server, pending, EntityPhase::Tick)
            .await?;
        self.run_entity_phase(&plan, &server, plan.take_deferred(), EntityPhase::Discard)
            .await
    }

    // ASYNC: An operation with world-wide effects waits for the preceding groups.
    pub(super) async fn run_entity_phase(
        self: &Arc<Self>,
        plan: &Arc<EntityTicks>,
        server: &Arc<Server>,
        mut pending: Vec<usize>,
        phase: EntityPhase,
    ) -> Result<(), RegionAccessError> {
        while !pending.is_empty() {
            let planning = plan.clone();
            let planning_server = server.clone();
            let indices = std::mem::take(&mut pending);
            let batches = self
                .run_simulation(move |world| {
                    world.entity_batches(&planning, indices, &planning_server)
                })
                .await?;

            let mut batches = batches.into_iter().peekable();
            while let Some(batch) = batches.next() {
                let local = batch.regions.is_some();
                let routes = batch.regions.unwrap_or_else(|| self.regions().routes());
                if routes.is_empty() {
                    // The last owner may have retired during planning, before any tick started.
                    pending.extend(batch.indices);
                    pending.extend(batches.flat_map(|batch| batch.indices));
                    pending.retain(|&i| self.can_tick_entity(plan, plan.entity(i)));
                    if !pending.is_empty() {
                        self.publish_tick_members(plan, &pending).await?;
                        if !self.regions().needs_maintenance() && self.regions().routes().is_empty()
                        {
                            return Err(SchedulerError::InactiveRegionContext.into());
                        }
                    }
                    break;
                }
                let mut work = vec![(routes, batch.indices)];
                if local && !plan.ordered_callbacks {
                    while let Some(batch) = batches.next_if(|batch| batch.regions.is_some()) {
                        if let Some(regions) = batch.regions {
                            work.push((regions, batch.indices));
                        }
                    }
                }
                let group = EntityGroup {
                    plan: plan.clone(),
                    server: server.clone(),
                    phase,
                    local,
                };
                let retry = self
                    .run_region_groups(work, move |world, context, groups| {
                        group.run(world, context, groups)
                    })
                    .await?;
                if !retry.is_empty() {
                    pending.extend(retry.into_iter().flatten());
                    pending.sort_unstable();
                    pending.extend(batches.flat_map(|batch| batch.indices));
                    self.publish_tick_members(plan, &pending).await?;
                    break;
                }
            }
        }
        Ok(())
    }

    fn entity_batches(
        &self,
        plan: &EntityTicks,
        pending: Vec<usize>,
        server: &Server,
    ) -> Vec<EntityBatch> {
        // With one region every turn needs the same lock, including riders and explosions.
        if self.regions().routes().len() == 1 {
            return vec![EntityBatch {
                regions: None,
                indices: pending,
            }];
        }
        let mut batches: Vec<EntityBatch> = Vec::new();
        for index in pending {
            let entity = plan.entity(index);
            if !self.can_tick_entity(plan, entity) {
                continue;
            }
            let regions = self.entity_tick_regions(plan, entity, server);
            if let Some(previous) = batches.last_mut()
                && previous.regions == regions
            {
                previous.indices.push(index);
            } else {
                batches.push(EntityBatch {
                    regions,
                    indices: vec![index],
                });
            }
        }
        batches
    }

    pub(super) fn can_tick_entity(&self, plan: &EntityTicks, entity: &Arc<dyn EntityBase>) -> bool {
        let base = entity.get_entity();
        !base.is_removed()
            && base.world.load().uuid == self.uuid
            && (Arc::ptr_eq(&self.entities.load(), &plan.entities)
                || self
                    .get_entity_by_id(base.entity_id)
                    .is_some_and(|current| Arc::ptr_eq(&current, entity)))
    }

    pub(super) fn entity_tick_regions(
        &self,
        plan: &EntityTicks,
        entity: &Arc<dyn EntityBase>,
        server: &Server,
    ) -> Option<Vec<RegionRoute>> {
        self.entity_routes_except(plan, entity, server, None)
    }

    /// Finds the regions an entity and its passengers may affect.
    ///
    /// An empty list means `local` already covers the turn. If the turn needs
    /// another region, the list includes the original region as well. `None`
    /// means the caller cannot safely limit the turn to a set of nearby regions.
    pub(super) fn entity_routes_except(
        &self,
        plan: &EntityTicks,
        entity: &Arc<dyn EntityBase>,
        server: &Server,
        local: Option<RegionRoute>,
    ) -> Option<Vec<RegionRoute>> {
        let mut routes = Vec::new();
        if entity.get_entity().has_passengers() {
            for member in self_and_passengers(entity) {
                self.collect_entity_regions(plan, member.as_ref(), server, &mut routes, None)?;
            }
        } else {
            self.collect_entity_regions(plan, entity.as_ref(), server, &mut routes, local)?;
        }
        routes.sort_unstable_by_key(|route| route.id);
        routes.dedup();
        Some(routes)
    }

    fn collect_entity_regions(
        &self,
        plan: &EntityTicks,
        entity: &dyn EntityBase,
        server: &Server,
        routes: &mut Vec<RegionRoute>,
        local: Option<RegionRoute>,
    ) -> Option<()> {
        let base = entity.get_entity();
        if base.entity_type == &EntityType::COMMAND_BLOCK_MINECART
            && self.level_info.load().game_rules.command_blocks_work
        {
            return None;
        }
        let directory = self.regions();
        let config = &server.advanced_config.world.entity_islands;
        let reach = entity_islands::EntityReach::of(entity, config).regional(config)?;
        let mut area = reach
            .body
            .minmax(&reach.entities)
            .minmax(&reach.players)
            .minmax(&reach.block_reads);
        if let Some(writes) = reach.block_writes {
            area = area.minmax(&writes);
        }
        for &index in &plan.passive_writers {
            let target = &plan.entities[index];
            let other = target.get_entity();
            let body = other.bounding_box.load();
            if (reach.entities.intersects(&body) || reach.links.contains(&other.entity_id))
                && let Some(writes) = target
                    .get_mob()
                    .and_then(crate::entity::mob::Mob::passive_block_writes)
            {
                routes.extend(self.regions_in_box(writes.blocks));
                routes.extend(self.regions_in_box(body.expand_all(writes.notification_radius)));
            }
        }
        let knot = match *base
            .delayed_leash
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
        {
            Some(DelayedLeash::Knot(pos)) => Some(pos),
            _ => None,
        };
        if let Some(route) = local
            && routes.is_empty()
            && reach.links.is_empty()
            && knot.is_none()
            && directory.covers_member_area(
                route,
                base.region_member(),
                Vector2::new(
                    (area.min.x.floor() as i32) >> 4,
                    (area.min.z.floor() as i32) >> 4,
                ),
                Vector2::new(
                    (area.max.x.floor() as i32) >> 4,
                    (area.max.z.floor() as i32) >> 4,
                ),
            )
        {
            return Some(());
        }
        routes.push(directory.published_region_for_member(base.region_member())?);
        routes.extend(self.regions_in_box(area));
        if let Some(pos) = knot {
            routes.extend(directory.region_at(pos.chunk_position()));
        }
        for id in reach.links {
            if let Some(linked) = self.get_entity_by_id(id) {
                let other = linked.get_entity();
                routes.extend(directory.published_region_for_member(other.region_member()));
                routes.extend(directory.region_at(other.chunk_pos.load()));
            }
        }
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::{Entity, ai::test_support, passive::cow::CowEntity, tnt::TNTEntity};
    use pumpkin_data::dimension::Dimension;
    use pumpkin_util::math::{position::BlockPos, vector2::Vector2, vector3::Vector3};
    use pumpkin_world::chunk::ChunkData;
    use std::{
        sync::{
            Condvar,
            atomic::{AtomicUsize, Ordering::Relaxed},
        },
        time::Duration,
    };

    #[test]
    fn island_planning_depends_on_region_size_and_worker_count() {
        assert!(!should_split_region(32, 32, 8));
        assert!(!should_split_region(500, 500, 1));
        assert!(should_split_region(64, 64, 2));
        assert!(should_split_region(250, 500, 8));
        assert!(!should_split_region(125, 500, 8));
        assert!(should_split_region(125, 500, 16));
    }

    #[tokio::test]
    async fn each_turn_orders_its_spawns_before_the_other_regions_finish()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let chunks = [Vector2::new(8, 8), Vector2::new(256, 8)];
        let add = |pos: Vector2<i32>| {
            let cow = CowEntity::new(Entity::new(
                world.clone(),
                Vector3::new(f64::from(pos.x * 16 + 1), 64.0, 136.0),
                &EntityType::COW,
            ));
            let id = cow.get_entity().entity_id;
            assert!(world.add_entity_silent(cow));
            id
        };
        for pos in chunks {
            world
                .level
                .loaded_chunks
                .insert(pos, ChunkData::empty_sync(pos.x, pos.y));
            add(pos);
            add(pos);
        }
        world.level.maintain_regions_for(chunks).await?;
        let routes = chunks.map(|pos| world.regions().region_at(pos).unwrap());
        assert_ne!(routes[0], routes[1]);
        let tick = || world.prepare_entity_ticks(&server, &[], chunks.into_iter().collect());
        let first = tick();
        let groups = EntityRegions::get(&world, &first).unwrap();
        let spawn = |plan: &EntityTicks, index| {
            let _scope = EntityTickScope;
            plan.set_order(index);
            add(plan.entity(index).get_entity().chunk_pos.load())
        };
        let spawned = || {
            world.entities.load()[4..]
                .iter()
                .map(|entity| entity.get_entity().entity_id)
                .collect::<Vec<_>>()
        };

        // The islands finish in reverse order. The other region is still mid-turn.
        let a2 = spawn(&first, 1);
        let b2 = spawn(&first, 3);
        let a1 = spawn(&first, 0);
        groups.order_spawns(&world, &first, &routes[..1]);
        assert_eq!(spawned(), [a1, b2, a2]);

        let second = tick();
        let c2 = spawn(&second, 1);
        let b1 = spawn(&first, 2);
        groups.order_spawns(&world, &first, &routes[1..]);
        assert_eq!(spawned(), [a1, b1, a2, c2, b2]);
        let c1 = spawn(&second, 0);
        second.order_spawns(&world, |_| true);
        assert_eq!(spawned(), [a1, b1, a2, c1, b2, c2]);
        server.shutdown().await;
        Ok(())
    }

    struct IslandProbe {
        entity: Entity,
        order: usize,
        next: Arc<AtomicUsize>,
        started: Arc<(Mutex<usize>, Condvar)>,
    }

    impl EntityBase for IslandProbe {
        fn get_entity(&self) -> &Entity {
            &self.entity
        }

        fn get_living_entity(&self) -> Option<&crate::entity::living::LivingEntity> {
            None
        }

        fn cast_any(&self) -> &dyn std::any::Any {
            self
        }

        fn tick(&self, _: &dyn EntityBase, _: &Server) {
            let world = self.entity.world.load();
            let route = world
                .published_member_route(self.entity.region_member())
                .unwrap();
            assert!(RegionContext::current().unwrap().contains_route(route));
            assert_eq!(self.next.fetch_add(1, Relaxed), self.order);
            if self.order == 0 {
                // A serial implementation would time out waiting for the second island.
                let (started, ready) = &*self.started;
                let mut count = started.lock().unwrap();
                *count += 1;
                ready.notify_all();
                let (count, _) = ready
                    .wait_timeout_while(count, Duration::from_secs(3), |count| *count < 2)
                    .unwrap();
                assert_eq!(*count, 2);
            }
        }
    }

    #[tokio::test]
    async fn a_saved_entity_activated_after_region_maintenance_ticks_once()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let pos = Vector2::new(0, 0);
        world
            .level
            .insert_loaded_chunk(pos, ChunkData::empty_sync(0, 0));
        let cow = |x| {
            CowEntity::new(Entity::new(
                world.clone(),
                Vector3::new(x, 64.0, 4.5),
                &EntityType::COW,
            ))
        };
        let resident = cow(4.5);
        assert!(world.add_entity_silent(resident.clone()));
        let saved = world.level.load_entity_chunk(pos).await?;
        let mut record = pumpkin_nbt::compound::NbtCompound::new();
        cow(10.5).write_nbt(&mut record);
        saved.data.lock().unwrap().push(record);
        world.level.maintain_regions_for([pos]).await?;

        // Login can activate a watched chunk before the tick snapshots the entity list.
        let loaded = world.activate_entity_chunk(&saved).unwrap();
        assert_eq!(loaded.len(), 1);
        let newcomer = loaded[0].get_entity();
        assert!(
            world
                .regions()
                .published_region_for_member(newcomer.region_member())
                .is_none()
        );
        let plan = world.prepare_entity_ticks(&server, &[], std::iter::once(pos).collect());
        world
            .tick_entity_groups(Arc::new(plan), server.clone())
            .await?;
        assert_eq!(resident.get_entity().tick_count.load(Relaxed), 1);
        assert_eq!(newcomer.tick_count.load(Relaxed), 1);
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn independent_islands_share_one_region_and_preserve_entity_order()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let remote = Vector2::new(256, 8);
        let chunks: Vec<_> = (8..=16)
            .map(|x| Vector2::new(x, 8))
            .chain([remote])
            .collect();
        for pos in &chunks {
            world
                .level
                .loaded_chunks
                .insert(*pos, ChunkData::empty_sync(pos.x, pos.y));
        }
        let active = chunks.iter().copied().collect();
        let started = Arc::new((Mutex::new(0), Condvar::new()));
        let counters = [Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0))];
        // The first entity belongs to another region, so island indices differ
        // from the indices used to retry a turn.
        let other = CowEntity::new(Entity::new(
            world.clone(),
            Vector3::new(4100.0, 64.0, 136.0),
            &EntityType::COW,
        ));
        assert!(world.add_entity_silent(other.clone()));
        // Interleave two groups that are far enough apart to tick independently.
        for order in 0..32 {
            for (column, next) in counters.iter().enumerate() {
                let entity = Entity::new(
                    world.clone(),
                    Vector3::new(136.0 + column as f64 * 128.0, 64.0, 136.0),
                    &EntityType::ARMOR_STAND,
                );
                assert!(world.add_entity_silent(Arc::new(IslandProbe {
                    entity,
                    order,
                    next: next.clone(),
                    started: started.clone(),
                })));
            }
        }
        world.level.maintain_regions_for(chunks).await?;
        let plan = world.prepare_entity_ticks(&server, &[], active);
        let groups = EntityRegions::get(&world, &plan).unwrap();
        assert_eq!(groups.groups.len(), 2);
        let batch = groups
            .groups
            .iter()
            .find(|group| group.indices.len() == 64)
            .unwrap();
        let pool = rayon::ThreadPoolBuilder::new().num_threads(2).build()?;
        let tick = || {
            pool.install(|| {
                batch.scheduler.owner().try_run(|context| {
                    plan.tick_local(
                        &world,
                        context,
                        &server,
                        &batch.indices,
                        batch.island_schedule.as_ref(),
                        None,
                    )
                })
            })
        };
        assert!(tick()?.unwrap()?.is_empty());
        assert_eq!(counters.each_ref().map(|next| next.load(Relaxed)), [32, 32]);

        // A leash added after grouping moves one island's remaining turns
        // to the cross-region path. The other island can finish as usual.
        for counter in &counters {
            counter.store(0, Relaxed);
        }
        *started.0.lock().unwrap() = 0;
        let linked = plan.entity(batch.indices[2]).get_entity();
        *linked.delayed_leash.lock().unwrap() =
            Some(DelayedLeash::Knot(BlockPos::new(4100, 64, 136)));
        let pending = tick()?.unwrap()?;
        assert_eq!(
            pending,
            batch.indices[2..]
                .iter()
                .step_by(2)
                .copied()
                .collect::<Vec<_>>()
        );
        assert_eq!(counters.each_ref().map(|next| next.load(Relaxed)), [1, 32]);
        assert_eq!(other.get_entity().tick_count.load(Relaxed), 0);
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn hitting_an_idle_creaking_reserves_its_distant_heart()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::mob::creaking::CreakingEntity;

        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let here = Vector2::new(0, 0);
        let home = BlockPos::new(4096, 64, 0);
        for chunk in [here, home.chunk_position()] {
            world
                .level
                .insert_loaded_chunk(chunk, ChunkData::empty_sync(chunk.x, chunk.y));
        }
        let pos = Vector3::new(4.0, 64.0, 8.0);
        let arrow = Arc::new(Entity::new(world.clone(), pos, &EntityType::ARROW));
        let protector = CreakingEntity::new(Entity::new(world.clone(), pos, &EntityType::CREAKING));
        protector.set_transient(home);
        assert!(world.add_entity_silent(arrow));
        assert!(world.add_entity_silent(protector));
        world
            .level
            .maintain_regions_for([here, home.chunk_position()])
            .await?;
        let heart = world
            .regions()
            .region_at(home.chunk_position())
            .ok_or("missing heart region")?;
        assert_ne!(world.regions().region_at(here), Some(heart));
        let mut plan = world.prepare_entity_ticks(&server, &[], std::iter::once(here).collect());
        plan.tickable.retain(|(index, _)| {
            plan.entities[*index].get_entity().entity_type == &EntityType::ARROW
        });
        let batches = world.entity_batches(&plan, vec![0], &server);
        assert!(
            batches[0]
                .regions
                .as_ref()
                .is_some_and(|routes| routes.contains(&heart))
        );
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn only_unrelated_regions_run_before_a_cross_region_leash_update()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let chunks = [
            Vector2::new(0, 0),
            Vector2::new(256, 0),
            Vector2::new(512, 0),
        ];
        let cows = chunks.map(|chunk| {
            world
                .level
                .loaded_chunks
                .insert(chunk, ChunkData::empty_sync(chunk.x, chunk.y));
            let cow = CowEntity::new(Entity::new(
                world.clone(),
                Vector3::new(f64::from(chunk.x * 16 + 4), 64.0, 8.0),
                &EntityType::COW,
            ));
            assert!(world.add_entity_silent(cow.clone()));
            cow
        });
        *world.active_chunks.write().unwrap() = Arc::new(chunks.into_iter().collect());
        world.level.maintain_regions_for(chunks).await?;
        let knot = BlockPos::new(chunks[1].x * 16 + 4, 64, 8);
        *cows[0].get_entity().delayed_leash.lock().unwrap() = Some(DelayedLeash::Knot(knot));

        let group = EntityGroup {
            plan: Arc::new(world.prepare_entity_ticks(
                &server,
                &[],
                world.ticking_chunks(&super::super::DeferredRegions::default()),
            )),
            server: server.clone(),
            phase: EntityPhase::Tick,
            local: true,
        };
        let pending = world
            .run_simulation(move |world| group.run_local(&world, vec![0, 1, 2]))
            .await??;
        assert_eq!(pending, [0, 1]);
        assert_eq!(
            cows.each_ref()
                .map(|cow| cow.get_entity().tick_count.load(Relaxed)),
            [0, 0, 1]
        );
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_detonation_keeps_later_turns_in_list_order() -> Result<(), Box<dyn std::error::Error>>
    {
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
        *world.active_chunks.write().unwrap() = Arc::new(chunks.into_iter().collect());
        let tnt = TNTEntity::primed(&world, &BlockPos::new(4, 64, 8), 1, None);
        let cow = CowEntity::new(Entity::new(
            world.clone(),
            Vector3::new(4100.0, 64.0, 8.0),
            &EntityType::COW,
        ));
        assert!(world.add_entity_silent(tnt));
        assert!(world.add_entity_silent(cow.clone()));
        world.level.maintain_regions_for(chunks).await?;
        let group = EntityGroup {
            plan: Arc::new(world.prepare_entity_ticks(
                &server,
                &[],
                world.ticking_chunks(&super::super::DeferredRegions::default()),
            )),
            server: server.clone(),
            phase: EntityPhase::Tick,
            local: true,
        };
        let pending = world
            .run_simulation(move |world| group.run_local(&world, vec![0, 1]))
            .await??;
        assert_eq!(pending, [0, 1]);
        assert_eq!(cow.get_entity().tick_count.load(Relaxed), 0);
        server.shutdown().await;
        Ok(())
    }
}
