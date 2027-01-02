//! Runs gameplay callbacks in the regions whose state they can read or change.
//!
//! For a block update, the block's position usually tells us which region to
//! lock. Moving a vehicle between worlds takes more work. The vehicle, its
//! passengers and the destination can all belong to different regions, and a
//! passenger can dismount while the transfer waits. The world checks the
//! group again after acquiring the locks and before calling the transfer code.
//!
//! # Grouping work
//!
//! Two operations that need the same region have to take turns. If a third
//! operation needs a region held by either of them, it joins the same group.
//! The group runs in input order while unrelated groups can run in parallel.
//!
//! Several small batches of chunk ticks can also share a job on the simulation
//! pool. Each batch still locks its own region. If one region is busy, the
//! worker can move on to the next batch and let the caller retry the busy one.
//!
//! # Access from outside a tick
//!
//! Use [`WorldHandle::run_at`] to work at a position in a loaded chunk. The
//! callback receives a [`RegionWorld`] for the duration of the call. This keeps
//! the region locked while the callback reads or changes blocks, even if a
//! plugin calls back into the world.

use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::Arc,
};

use crossbeam::atomic::AtomicCell;
use pumpkin_data::BlockStateId;
use pumpkin_scheduler::{
    CpuExecutor, CpuWorkClass, RegionContext, RegionDomainId, RegionOwner, RegionRoute,
    SchedulerError,
};
use pumpkin_util::math::boundingbox::BoundingBox;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector2::Vector2;
use pumpkin_world::{
    region::{DeferredRegions, RegionBatch},
    world::BlockFlags,
};
use rustc_hash::FxHashMap;
use thiserror::Error;

use super::World;
use crate::entity::{EntityBase, player::Player};

/// Keep each region's callbacks together. Two jobs per worker leave room for
/// uneven callback costs. Cap the target so a busy region runs on its own.
fn chunk_tick_jobs<T>(
    batches: impl Iterator<Item = RegionBatch<T>>,
    callbacks: usize,
    workers: usize,
) -> Vec<Vec<RegionBatch<T>>> {
    let target = callbacks.div_ceil(workers * 2).clamp(1, 256);
    let mut jobs = Vec::new();
    let mut job = Vec::new();
    let mut count = 0;
    for batch in batches {
        if batch.1.len() >= target {
            jobs.push(vec![batch]);
            continue;
        }
        count += batch.1.len();
        job.push(batch);
        if count >= target {
            jobs.push(std::mem::take(&mut job));
            count = 0;
        }
    }
    if !job.is_empty() {
        jobs.push(job);
    }
    jobs
}

/// Groups operations connected by a common region, preserving input order
/// within each group. The order of the groups themselves is unspecified.
pub(super) fn group_region_work<T>(
    items: Vec<(Vec<RegionRoute>, T)>,
) -> impl Iterator<Item = (FxHashMap<RegionDomainId, RegionRoute>, Vec<T>)> {
    let mut sets = super::entity_islands::DisjointSets::new(items.len());
    let mut by_owner = FxHashMap::default();
    for (index, (routes, _)) in items.iter().enumerate() {
        for route in routes {
            if let Some(previous) = by_owner.insert(route.id, index) {
                sets.union(index, previous);
            }
        }
    }
    let mut groups = FxHashMap::default();
    for (index, (routes, item)) in items.into_iter().enumerate() {
        let (owners, items) = groups
            .entry(sets.find(index))
            .or_insert_with(|| (FxHashMap::default(), Vec::new()));
        for route in routes {
            owners.insert(route.id, route);
        }
        items.push(item);
    }
    groups.into_values()
}

#[derive(Clone)]
pub(crate) enum PlayerChunks {
    /// Activation needs the terrain and the region for this exact chunk.
    Watched(Vector2<i32>),
    /// Settle every delivery token, but only pair entities in chunks still loaded.
    Delivery(Vec<Vector2<i32>>),
}

impl PlayerChunks {
    fn positions(&self) -> &[Vector2<i32>] {
        match self {
            Self::Watched(pos) => std::slice::from_ref(pos),
            Self::Delivery(positions) => positions,
        }
    }
}

fn transfer_owners(
    entity: &Arc<dyn EntityBase>,
    destination: &Arc<World>,
    position: BlockPos,
    extra: &[Arc<dyn EntityBase>],
) -> Result<Vec<RegionOwner<()>>, SchedulerError> {
    let mut owners = FxHashMap::default();
    let entities = crate::entity::r#type::self_and_passengers(entity);
    for entity in entities.iter().chain(extra) {
        let base = entity.get_entity();
        if base.is_removed() {
            continue;
        }
        let world = base.world.load_full();
        let route = world
            .regions()
            .published_region_for_member(base.region_member())
            .or_else(|| world.regions().region_for_member(base.region_member()))
            .ok_or_else(|| {
                if world.regions().is_closed() {
                    SchedulerError::Stopped
                } else {
                    SchedulerError::InactiveRegionContext
                }
            })?;
        owners.insert(route.id, world.regions().owner(route)?);
        // A move may already be visible at the destination while the source
        // still owns the entity. Keep both until the directory publishes it.
        if let Some(current) = world.regions().region_at(base.chunk_pos.load())
            && current != route
        {
            owners.insert(current.id, world.regions().owner(current)?);
        }
        for id in super::entity_islands::links_of(entity.as_ref()) {
            if let Some(linked) = world.get_entity_by_id(id) {
                let linked_world = linked.get_entity().world.load_full();
                if let Some(route) = linked_world
                    .regions()
                    .published_region_for_member(linked.get_entity().region_member())
                {
                    owners.insert(route.id, linked_world.regions().owner(route)?);
                }
                if let Some(current) = linked_world
                    .regions()
                    .region_at(linked.get_entity().chunk_pos.load())
                {
                    owners.insert(current.id, linked_world.regions().owner(current)?);
                }
            }
        }
    }
    let route = destination
        .regions()
        .region_at(position.chunk_position())
        .ok_or_else(|| {
            if destination.regions().is_closed() {
                SchedulerError::Stopped
            } else {
                SchedulerError::InactiveRegionContext
            }
        })?;
    owners.insert(route.id, destination.regions().owner(route)?);
    Ok(owners.into_values().collect())
}

fn execute_transfer<T>(
    context: &RegionContext,
    _retained: pumpkin_scheduler::RegionInvocationGuard,
    work: impl FnOnce() -> T,
) -> Result<T, SchedulerError> {
    context.execute(|| {
        // A region can stop while the job waits for a worker or the execution permit.
        let _active = context.retain()?;
        Ok(work())
    })
}

/// A split or merge can retire a region while its updates are waiting.
/// Only a batch whose callback never started can be retried in full.
enum RegionGroupResult<T, R> {
    Finished(R),
    Retired(T),
}

impl World {
    pub(crate) fn regions_in_box(&self, area: BoundingBox) -> Vec<RegionRoute> {
        self.regions().routes_in_area(
            Vector2::new(
                (area.min.x.floor() as i32) >> 4,
                (area.min.z.floor() as i32) >> 4,
            ),
            Vector2::new(
                (area.max.x.floor() as i32) >> 4,
                (area.max.z.floor() as i32) >> 4,
            ),
        )
    }

    /// Requests a plugin teleport from the entity's current region. If the
    /// destination needs another region, the move runs after the caller can
    /// release its own region. The entity may have left the world by then.
    pub fn request_plugin_teleport(
        self: &Arc<Self>,
        entity: Arc<dyn EntityBase>,
        position: pumpkin_util::math::vector3::Vector3<f64>,
        yaw: Option<f32>,
        pitch: Option<f32>,
    ) -> Result<(), RegionAccessError> {
        use crate::plugin::player::player_teleport::TeleportCause;

        let source = entity.get_entity().world.load_full();
        let target = BlockPos::floored_v(position);
        let regional = source
            .server
            .upgrade()
            .is_some_and(|server| server.advanced_config.world.region_tick_scheduler);
        if regional {
            let context = RegionContext::current().ok_or(SchedulerError::InactiveRegionContext)?;
            let member = entity.get_entity().region_member();
            if !source
                .regions()
                .published_region_for_member(member)
                .is_some_and(|route| context.contains_route(route))
            {
                return Err(RegionAccessError::OutsideRegion);
            }
            // Only players have a coordinated cross-world transfer path.
            if !Arc::ptr_eq(self, &source) && entity.get_player().is_none() {
                return Err(RegionAccessError::OutsideRegion);
            }
            let request = entity.get_entity().invalidate_pending_teleports();
            if Arc::ptr_eq(self, &source)
                && !transfer_owners(&entity, self, target, &[]).is_ok_and(|owners| {
                    owners
                        .iter()
                        .all(|owner| context.contains_route(owner.route()))
                })
            {
                let world = self.clone();
                let started = self.level.spawn_detached(async move {
                    let Some(_ticket) = world.level.retain_chunk(target.chunk_position()).await
                    else {
                        return;
                    };
                    if entity.get_entity().teleport_revision() != request {
                        return;
                    }
                    // Loading may need shutdown to cancel the request. Once admitted,
                    // the teleport must finish before the final save.
                    let Some(admission) = world.admit_transfer(&world) else {
                        return;
                    };
                    let result = world
                        .run_entity_transition(
                            entity,
                            world.clone(),
                            target,
                            Vec::new(),
                            move |world, entity| {
                                let _admission = admission;
                                // A newer teleport may have won while waiting for either owner.
                                if entity.get_entity().teleport_revision() != request {
                                    return;
                                }
                                entity.teleport_with_cause(
                                    position,
                                    yaw,
                                    pitch,
                                    world.clone(),
                                    TeleportCause::Plugin,
                                );
                            },
                        )
                        .await;
                    if let Err(error) = result
                        && !error.is_owner_unavailable()
                    {
                        tracing::warn!("Failed to teleport entity to {target:?}: {error}");
                    }
                });
                if !started {
                    return Err(SchedulerError::Stopped.into());
                }
                return Ok(());
            }
        }
        entity.teleport_with_cause(position, yaw, pitch, self.clone(), TeleportCause::Plugin);
        Ok(())
    }

    /// Check the final target again after teleport handlers have had a chance to redirect it.
    pub(crate) fn permits_plugin_teleport(
        &self,
        position: pumpkin_util::math::vector3::Vector3<f64>,
    ) -> bool {
        if !self
            .server
            .upgrade()
            .is_some_and(|server| server.advanced_config.world.region_tick_scheduler)
        {
            return true;
        }
        let chunk = BlockPos::floored_v(position).chunk_position();
        RegionContext::current().is_some_and(|context| {
            self.regions()
                .region_at(chunk)
                .is_some_and(|route| context.contains_route(route))
        })
    }

    /// Runs a transfer on the simulation pool with the source and destination locked.
    ///
    /// Include any other entities the callback will move in `extra`. The transfer
    /// returns `Ok(None)` if the entity was removed or left this world before
    /// the callback could start.
    // ASYNC: Passengers and their regions can change while the transfer waits.
    pub(crate) async fn run_entity_transition<T, F>(
        self: &Arc<Self>,
        entity: Arc<dyn EntityBase>,
        destination: Arc<Self>,
        position: BlockPos,
        extra: Vec<Arc<dyn EntityBase>>,
        work: F,
    ) -> Result<Option<T>, RegionAccessError>
    where
        T: Send + 'static,
        F: FnOnce(&Arc<Self>, &Arc<dyn EntityBase>) -> T + Send + 'static,
    {
        let executor = CpuExecutor::shared(CpuWorkClass::Simulation)?;
        let world = self.clone();
        let moving = entity.clone();
        let result = self
            .with_entity_transition(
                entity,
                destination,
                position,
                extra,
                move |context, retained| async move {
                    // A submitted job still needs its reservations if the waiter is cancelled.
                    executor
                        .run(move || execute_transfer(&context, retained, || work(&world, &moving)))
                        .await?
                },
            )
            .await?;
        Ok(result.transpose()?)
    }

    /// Returns `false` when the transfer needs another attempt on the next world tick.
    pub(super) async fn run_pending_transfer(
        self: &Arc<Self>,
        turn: Option<(
            &DeferredRegions,
            std::time::Instant,
            &mut super::shared_gameplay::SharedTurn,
        )>,
        entity: Arc<dyn EntityBase>,
        destination: Arc<Self>,
        position: BlockPos,
        extra: Vec<Arc<dyn EntityBase>>,
        work: impl FnOnce(&Arc<Self>, &Arc<dyn EntityBase>) + Send + 'static,
    ) -> Result<bool, RegionAccessError> {
        use super::shared_gameplay::{TurnAdmission, TurnScope};
        use futures::FutureExt;

        let Some(admission) = self.admit_transfer(&destination) else {
            return Ok(false);
        };
        // The worker must hold admission even if the caller cancels its future.
        let work = move |world: &Arc<Self>, entity: &Arc<dyn EntityBase>| {
            let _admission = admission;
            work(world, entity);
        };
        let Some((deferred, deadline, transfers)) = turn else {
            return self
                .run_entity_transition(entity, destination, position, extra, work)
                .await
                .map(|_| true);
        };
        if entity.get_entity().is_removed() || !Arc::ptr_eq(&entity.get_entity().world.load(), self)
        {
            return Ok(true);
        }
        let chunk = position.chunk_position();
        if Arc::ptr_eq(self, &destination) && deferred.contains_chunk(chunk) {
            return Ok(false);
        }
        if destination.regions().region_at(chunk).is_none() {
            destination
                .level
                .maintain_regions_for([chunk])
                .now_or_never()
                .unwrap_or(Ok(()))?;
        }
        let owners = match transfer_owners(&entity, &destination, position, &extra) {
            Err(SchedulerError::InactiveRegionContext) => return Ok(false),
            result => result?,
        };
        if owners.iter().any(|owner| deferred.contains(owner.route())) {
            return Ok(false);
        }
        transfers
            .run_in(
                self,
                TurnScope::Owners(owners),
                TurnAdmission::Retry(deadline),
                move |world, context| {
                    let Some(context) = context else {
                        return Err(SchedulerError::InactiveRegionContext);
                    };
                    match world.owns_transfer(context, &entity, &destination, position, &extra) {
                        Ok(true) => {
                            work(world, &entity);
                            Ok(true)
                        }
                        Ok(false) | Err(SchedulerError::InactiveRegionContext) => Ok(false),
                        Err(error) => Err(error),
                    }
                },
            )
            .await
    }

    fn owns_transfer(
        self: &Arc<Self>,
        context: &RegionContext,
        entity: &Arc<dyn EntityBase>,
        destination: &Arc<Self>,
        position: BlockPos,
        extra: &[Arc<dyn EntityBase>],
    ) -> Result<bool, SchedulerError> {
        if entity.get_entity().is_removed() || !Arc::ptr_eq(&entity.get_entity().world.load(), self)
        {
            return Ok(false);
        }
        let required = transfer_owners(entity, destination, position, extra)?;
        Ok(required
            .iter()
            .all(|owner| context.contains_route(owner.route())))
    }

    /// Keeps the regions involved in a transfer locked across calls that can suspend.
    ///
    /// Prefer `run_entity_transition` for synchronous changes. Both forms check
    /// the entity and its passengers before invoking `work` and run it at most once.
    // ASYNC: The source and destination must stay available to the same transfer.
    pub(crate) async fn with_entity_transition<T, F, Fut>(
        self: &Arc<Self>,
        entity: Arc<dyn EntityBase>,
        destination: Arc<Self>,
        position: BlockPos,
        extra: Vec<Arc<dyn EntityBase>>,
        work: F,
    ) -> Result<Option<T>, RegionAccessError>
    where
        T: Send,
        F: FnOnce(RegionContext, pumpkin_scheduler::RegionInvocationGuard) -> Fut + Send,
        Fut: std::future::Future<Output = T> + Send,
    {
        let chunk = position.chunk_position();
        let mut pending = Some(work);
        loop {
            if entity.get_entity().is_removed()
                || !Arc::ptr_eq(&entity.get_entity().world.load(), self)
            {
                return Ok(None);
            }
            if destination.regions().region_at(chunk).is_none() {
                if RegionContext::current().is_none() {
                    destination.level.maintain_regions_for([chunk]).await?;
                }
                if destination.regions().region_at(chunk).is_none() {
                    return Err(RegionAccessError::Unavailable {
                        x: chunk.x,
                        z: chunk.y,
                    });
                }
            }
            let revision = || (self.regions().revision(), destination.regions().revision());
            let before = revision();
            let attempt = async {
                let owners = transfer_owners(&entity, &destination, position, &extra)?;
                let entity = &entity;
                let destination = &destination;
                let extra = &extra;
                let pending = &mut pending;
                RegionOwner::run_group(owners, |context| async move {
                    let invocation = context.retain()?;
                    if !self.owns_transfer(&context, entity, destination, position, extra)? {
                        return Ok(None);
                    }
                    let work = pending
                        .take()
                        .ok_or(SchedulerError::InactiveRegionContext)?;
                    Ok(Some(work(context, invocation).await))
                })
                .await
            }
            .await;
            match attempt {
                Ok(Some(result)) => return Ok(Some(result)),
                Ok(None) => (),
                Err(error)
                    if pending.is_some()
                        && RegionContext::current().is_none()
                        && !self.regions().is_closed()
                        && !destination.regions().is_closed()
                        && (matches!(
                            error,
                            SchedulerError::Stopped | SchedulerError::StaleRegion { .. }
                        ) || (matches!(error, SchedulerError::InactiveRegionContext)
                            && (self.regions().needs_maintenance()
                                || destination.regions().needs_maintenance()))) =>
                {
                    // A merge can retire the old owners before it publishes the
                    // new ones. Finish that update before resolving the riders again.
                    self.level.maintain_regions().await?;
                    if !Arc::ptr_eq(self, &destination) {
                        destination.level.maintain_regions().await?;
                    }
                    if before == revision()
                        && !self.regions().needs_maintenance()
                        && !destination.regions().needs_maintenance()
                    {
                        return Err(error.into());
                    }
                }
                Err(error) => return Err(error.into()),
            }
        }
    }

    // ASYNC: The owner may retire before admission. Only retry unfinished turns.
    pub(super) async fn run_single_region_group<T, F>(
        self: &Arc<Self>,
        route: RegionRoute,
        turns: Vec<T>,
        work: F,
    ) -> Result<Vec<T>, RegionAccessError>
    where
        T: Send + 'static,
        F: Fn(&Arc<Self>, &RegionContext, Vec<T>) -> Result<Vec<T>, SchedulerError>
            + Send
            + Sync
            + 'static,
    {
        if self.regions().is_closed() {
            return Err(SchedulerError::Stopped.into());
        }
        let executor = CpuExecutor::shared(CpuWorkClass::Simulation)?;
        match self
            .run_tick_group(vec![route], turns, &executor, Arc::new(work))
            .await?
        {
            RegionGroupResult::Finished(turns) | RegionGroupResult::Retired(turns) => Ok(turns),
        }
    }

    /// Runs each group under the locks for all its regions.
    ///
    /// Return unfinished items from `work` if the group needs different regions.
    /// The caller gets those items back, along with any groups whose regions
    /// split or merged before their callback could start.
    // ASYNC: Groups that share no regions can run while another group waits for a lock.
    pub(super) async fn run_region_groups<T, F>(
        self: &Arc<Self>,
        items: Vec<(Vec<RegionRoute>, T)>,
        work: F,
    ) -> Result<Vec<T>, RegionAccessError>
    where
        T: Send + 'static,
        F: Fn(&Arc<Self>, &RegionContext, Vec<T>) -> Result<Vec<T>, SchedulerError>
            + Send
            + Sync
            + 'static,
    {
        if self.regions().is_closed() {
            return Err(SchedulerError::Stopped.into());
        }
        let executor = CpuExecutor::shared(CpuWorkClass::Simulation)?;
        let work = Arc::new(work);
        let groups = group_region_work(items).map(|(routes, turns)| {
            self.run_tick_group(
                routes.into_values().collect(),
                turns,
                &executor,
                work.clone(),
            )
        });
        let mut pending = Vec::new();
        for result in futures::future::join_all(groups).await {
            match result? {
                RegionGroupResult::Finished(items) | RegionGroupResult::Retired(items) => {
                    pending.extend(items);
                }
            }
        }
        Ok(pending)
    }

    /// Returns `None` if the player's region retired before the step could start.
    pub(super) fn try_player_step<R>(
        &self,
        context: &RegionContext,
        route: RegionRoute,
        work: impl FnOnce() -> R,
    ) -> Result<Option<R>, SchedulerError> {
        match context.with_region(route, work) {
            Err(SchedulerError::Stopped)
                if !self.regions().is_closed() && !self.regions().is_current(route) =>
            {
                Ok(None)
            }
            result => result.map(Some),
        }
    }

    // ASYNC: A region may split or merge before the group gets its turn.
    async fn run_tick_group<T, F, R>(
        self: &Arc<Self>,
        routes: Vec<RegionRoute>,
        turns: T,
        executor: &CpuExecutor,
        work: Arc<F>,
    ) -> Result<RegionGroupResult<T, R>, SchedulerError>
    where
        T: Send + 'static,
        R: Send + 'static,
        F: Fn(&Arc<Self>, &RegionContext, T) -> Result<R, SchedulerError> + Send + Sync + 'static,
    {
        let owners = routes
            .iter()
            .map(|&route| self.regions().owner(route))
            .collect::<Result<Vec<_>, _>>();
        // A merge can stop an owner while the worker is running. Keep the
        // worker's result and only retry turns the worker never took.
        let pending = Arc::new(AtomicCell::new(Some(turns)));
        let result = match owners {
            Err(error) => Err(error),
            Ok(owners) => {
                let world = self.clone();
                let pending = pending.clone();
                RegionOwner::run_group_on(owners, executor, move |context| {
                    let turns = pending
                        .take()
                        .ok_or(SchedulerError::InactiveRegionContext)?;
                    work(&world, &context, turns)
                })
                .await
            }
        };
        if matches!(
            result,
            Err(SchedulerError::Stopped | SchedulerError::StaleRegion { .. })
        ) && let Some(turns) = pending.take()
            && !self.regions().is_closed()
            && routes
                .iter()
                .any(|&route| !self.regions().is_current(route))
        {
            return Ok(RegionGroupResult::Retired(turns));
        }
        result.map(RegionGroupResult::Finished)
    }

    pub(crate) async fn run_chunk_job<T, F>(
        self: &Arc<Self>,
        pos: Vector2<i32>,
        work: F,
    ) -> Result<T, RegionAccessError>
    where
        T: Send + 'static,
        F: FnOnce(Arc<Self>) -> T + Send + 'static,
    {
        let executor = CpuExecutor::shared(CpuWorkClass::Simulation)?;
        let mut work = work;
        loop {
            if self.regions().region_at(pos).is_none() && RegionContext::current().is_none() {
                self.level.maintain_regions_for([pos]).await?;
            }
            let route = self
                .regions()
                .region_at(pos)
                .ok_or(RegionAccessError::Unavailable { x: pos.x, z: pos.y })?;
            let run = move |world: &Arc<Self>, _: &RegionContext, mut jobs: Vec<F>| {
                if world.regions().region_at(pos) != Some(route) {
                    return Ok(Err(jobs));
                }
                let job = jobs.pop().ok_or(SchedulerError::InactiveRegionContext)?;
                Ok(Ok(job(world.clone())))
            };
            match self
                .run_tick_group(vec![route], vec![work], &executor, Arc::new(run))
                .await?
            {
                RegionGroupResult::Finished(Ok(value)) => return Ok(value),
                RegionGroupResult::Retired(mut jobs)
                | RegionGroupResult::Finished(Err(mut jobs)) => {
                    work = jobs.pop().ok_or(SchedulerError::InactiveRegionContext)?;
                }
            }
        }
    }

    fn player_chunk_routes(
        &self,
        player: &Player,
        chunks: &PlayerChunks,
    ) -> Option<Vec<RegionRoute>> {
        let mut routes = FxHashMap::default();
        let route = self
            .regions()
            .published_region_for_member(player.get_entity().region_member())?;
        routes.insert(route.id, route);
        for &chunk in chunks.positions() {
            if matches!(chunks, PlayerChunks::Delivery(_)) && !self.level.is_chunk_loaded(&chunk) {
                continue;
            }
            let route = self.regions().region_at(chunk)?;
            routes.insert(route.id, route);
            let area = BoundingBox::new(
                pumpkin_util::math::vector3::Vector3::new(
                    f64::from(chunk.x) * 16.0,
                    f64::from(self.get_bottom_y()),
                    f64::from(chunk.y) * 16.0,
                ),
                pumpkin_util::math::vector3::Vector3::new(
                    (f64::from(chunk.x) + 1.0) * 16.0,
                    f64::from(self.get_top_y()),
                    (f64::from(chunk.y) + 1.0) * 16.0,
                ),
            );
            for entity in self.get_all_at_box(&area) {
                if let Some(route) = self
                    .regions()
                    .published_region_for_member(entity.get_entity().region_member())
                {
                    routes.insert(route.id, route);
                }
            }
        }
        Some(routes.into_values().collect())
    }

    /// Applies a chunk operation to a player who may have moved since it started.
    ///
    /// The callback needs the player's current region and the regions of the
    /// chunks and entities it can affect. A disconnect or a change of world
    /// makes the result obsolete, so the callback is skipped in either case.
    pub(crate) async fn run_player_chunk_job<T, F>(
        self: &Arc<Self>,
        player: Arc<Player>,
        chunks: PlayerChunks,
        work: F,
    ) -> Result<Option<T>, RegionAccessError>
    where
        T: Send + 'static,
        F: FnOnce(Arc<Self>, Arc<Player>) -> T + Send + 'static,
    {
        let executor = CpuExecutor::shared(CpuWorkClass::Simulation)?;
        let mut work = work;
        let selected = player.clone();
        let checking = chunks.clone();
        let run = Arc::new(
            move |world: &Arc<Self>, context: &RegionContext, callback: F| {
                if world.regions().is_closed()
                    || !Arc::ptr_eq(&selected.world(), world)
                    || selected.client.closed()
                {
                    return Ok(Ok(None));
                }
                let required = world.player_chunk_routes(&selected, &checking);
                if required
                    .is_none_or(|routes| routes.iter().any(|&route| !context.contains_route(route)))
                {
                    return Ok(Err(callback));
                }
                Ok(Ok(Some(callback(world.clone(), selected.clone()))))
            },
        );
        loop {
            if self.regions().is_closed()
                || !Arc::ptr_eq(&player.world(), self)
                || player.client.closed()
            {
                return Ok(None);
            }
            let routes = if let Some(routes) = self.player_chunk_routes(&player, &chunks) {
                routes
            } else {
                self.level
                    .maintain_regions_for(chunks.positions().iter().copied())
                    .await?;
                let Some(routes) = self.player_chunk_routes(&player, &chunks) else {
                    if matches!(chunks, PlayerChunks::Delivery(_))
                        && self.regions().needs_maintenance()
                    {
                        continue;
                    }
                    return Ok(None);
                };
                routes
            };
            match self
                .run_tick_group(routes, work, &executor, run.clone())
                .await?
            {
                RegionGroupResult::Finished(Ok(result)) => return Ok(result),
                RegionGroupResult::Finished(Err(callback)) => work = callback,
                RegionGroupResult::Retired(callback) => {
                    work = callback;
                    self.maintain_regions().await?;
                }
            }
        }
    }

    /// Runs gameplay whose effects cannot be confined to a known set of regions.
    /// With regional ticking enabled, this waits for every current region in the world.
    pub(crate) async fn run_shared_gameplay<T, F>(
        self: &Arc<Self>,
        work: F,
    ) -> Result<T, RegionAccessError>
    where
        T: Send + 'static,
        F: FnOnce(Arc<Self>) -> T + Send + 'static,
    {
        if self.regions().is_closed() {
            return Err(SchedulerError::Stopped.into());
        }
        let regional = self
            .server
            .upgrade()
            .is_some_and(|server| server.advanced_config.world.region_tick_scheduler);
        if !regional {
            return self.run_simulation(work).await.map_err(Into::into);
        }
        let region_map_guard = self.regions().lock_region_map().await?;
        let owners = self.regions().owners();
        let guarded = move |world| {
            let _region_map_guard = region_map_guard;
            work(world)
        };
        if owners.is_empty() {
            return self.run_simulation(guarded).await.map_err(Into::into);
        }
        let executor = CpuExecutor::shared(CpuWorkClass::Simulation)?;
        let world = self.clone();
        Ok(RegionOwner::run_group_on(owners, &executor, move |_| Ok(guarded(world))).await?)
    }

    /// Runs a simulation closure while reserving all current regions in the world,
    /// even when `region_tick_scheduler` is disabled, so concurrent `WorldHandle::run_at`
    /// callbacks wait for it to finish.
    pub(super) async fn run_all_regions<T, F>(
        self: &Arc<Self>,
        work: F,
    ) -> Result<T, RegionAccessError>
    where
        T: Send + 'static,
        F: FnOnce(Arc<Self>) -> T + Send + 'static,
    {
        if self.regions().is_closed() {
            return Err(SchedulerError::Stopped.into());
        }
        let region_map_guard = self.regions().lock_region_map().await?;
        let owners = self.regions().owners();
        let guarded = move |world| {
            let _region_map_guard = region_map_guard;
            work(world)
        };
        if owners.is_empty() {
            return self.run_simulation(guarded).await.map_err(Into::into);
        }
        let executor = CpuExecutor::shared(CpuWorkClass::Simulation)?;
        let world = self.clone();
        Ok(RegionOwner::run_group_on(owners, &executor, move |_| Ok(guarded(world))).await?)
    }

    /// Runs shared work only if the map and all its regions can be acquired now.
    /// A busy region leaves the input with the caller for a later tick.
    pub(super) fn try_shared_gameplay<T>(
        self: &Arc<Self>,
        input: T,
        work: impl FnOnce(&Arc<Self>, T),
    ) -> Result<Option<T>, SchedulerError> {
        let Some(_map) = self.regions().try_lock_region_map() else {
            return Ok(Some(input));
        };
        let owners = self.regions().owners();
        if owners.is_empty() {
            work(self, input);
            return Ok(None);
        }
        let mut pending = Some(input);
        RegionOwner::try_run_group(owners, |_| {
            if let Some(input) = pending.take() {
                work(self, input);
            }
        })?;
        Ok(pending)
    }

    /// Runs CPU work on the simulation pool without acquiring any region locks.
    /// The caller must arrange access to any live world state the job needs.
    pub(crate) async fn run_simulation<T, F>(self: &Arc<Self>, work: F) -> Result<T, SchedulerError>
    where
        T: Send + 'static,
        F: FnOnce(Arc<Self>) -> T + Send + 'static,
    {
        let world = self.clone();
        CpuExecutor::shared(CpuWorkClass::Simulation)?
            .run(move || work(world))
            .await
    }

    /// Returns updates that still need a region. Drop work for unloaded
    /// chunks and preserve the order of callbacks within each region.
    // ASYNC: Wait for the affected regions without holding a queue lock.
    pub(super) async fn run_chunk_updates<T, F>(
        self: &Arc<Self>,
        items: Vec<T>,
        chunk: impl Fn(&T) -> Vector2<i32> + Send + Sync + 'static,
        apply: F,
    ) -> Result<Vec<T>, RegionAccessError>
    where
        T: Send + 'static,
        F: Fn(&Arc<Self>, Vec<T>) + Send + Sync + 'static,
    {
        if items.is_empty() {
            return Ok(items);
        }
        if self.server.upgrade().is_none_or(|server| {
            !server.advanced_config.world.region_tick_scheduler
                || super::entity_islands::plugins_observe_entity_ticks(&server.plugin_manager)
        }) {
            self.run_shared_gameplay(move |world| apply(&world, items))
                .await?;
            return Ok(Vec::new());
        }
        let mut routes = FxHashMap::default();
        for item in &items {
            routes.entry(chunk(item)).or_insert(None);
        }
        self.regions().resolve_routes(&mut routes);
        let mut groups = FxHashMap::default();
        let mut waiting = Vec::new();
        for item in items {
            let pos = chunk(&item);
            if let Some(route) = routes[&pos] {
                groups.entry(route).or_insert_with(Vec::new).push(item);
            } else if self.level.is_chunk_loaded(&pos) {
                // A load can finish after the tick published its regions.
                // Keep the work queued until the new cell has an owner.
                waiting.push(item);
            }
        }
        if groups.is_empty() {
            return Ok(waiting);
        }
        let executor = CpuExecutor::shared(CpuWorkClass::Simulation)?;
        let run = Arc::new(
            move |world: &Arc<Self>, context: &RegionContext, items: Vec<T>| {
                if !world
                    .regions()
                    .covers_chunks(context.route(), items.iter().map(&chunk))
                {
                    return Ok(items);
                }
                apply(world, items);
                Ok(Vec::new())
            },
        );
        let jobs = groups
            .into_iter()
            .map(|(route, items)| self.run_tick_group(vec![route], items, &executor, run.clone()));
        for result in futures::future::join_all(jobs).await {
            match result? {
                RegionGroupResult::Finished(items) | RegionGroupResult::Retired(items) => {
                    waiting.extend(items);
                }
            }
        }
        Ok(waiting)
    }

    /// Runs chunk updates in order within each region and sums the results.
    /// For block entity ticks, each worker reports how many block entities
    /// it actually ticked. A chunk can contain any number of them.
    pub(super) async fn run_counted_chunk_updates<T, F>(
        self: &Arc<Self>,
        items: Vec<T>,
        chunk: impl Fn(&T) -> Vector2<i32> + Send + Sync + 'static,
        apply: F,
    ) -> Result<usize, RegionAccessError>
    where
        T: Send + 'static,
        F: Fn(&Arc<Self>, Vec<T>) -> usize + Send + Sync + 'static,
    {
        if items.is_empty() {
            return Ok(0);
        }
        if self.server.upgrade().is_none_or(|server| {
            !server.advanced_config.world.region_tick_scheduler
                || super::entity_islands::plugins_observe_entity_ticks(&server.plugin_manager)
        }) {
            return self
                .run_shared_gameplay(move |world| apply(&world, items))
                .await;
        }
        let mut routes = FxHashMap::default();
        for item in &items {
            routes.entry(chunk(item)).or_insert(None);
        }
        self.regions().resolve_routes(&mut routes);
        // A chunk can unload between producing an update and sending it. The
        // callback still has to run, even if its original region has retired.
        if routes.values().any(Option::is_none) {
            return self
                .run_shared_gameplay(move |world| apply(&world, items))
                .await;
        }
        let mut groups = FxHashMap::default();
        for item in items {
            let route = routes[&chunk(&item)].ok_or(SchedulerError::InactiveRegionContext)?;
            groups.entry(route).or_insert_with(Vec::new).push(item);
        }
        if self.regions().is_closed() {
            return Err(SchedulerError::Stopped.into());
        }
        self.dispatch_batches(
            groups,
            Arc::new(move |item: &T| Some(chunk(item))),
            false,
            Arc::new(apply),
        )
        .await
    }

    pub(crate) async fn run_region_batches<T, F, P>(
        self: &Arc<Self>,
        items: impl IntoIterator<Item = T>,
        chunk: P,
        work: F,
    ) -> Result<(), RegionAccessError>
    where
        T: Send + 'static,
        P: Fn(&T) -> Vector2<i32> + Send + Sync + 'static,
        F: Fn(&Arc<Self>, T) + Send + Sync + 'static,
    {
        self.run_batches(
            items,
            move |item| Some(chunk(item)),
            false,
            move |world, items| {
                for item in items {
                    work(world, item);
                }
            },
        )
        .await
    }

    pub(super) async fn run_batches<T, F, P>(
        self: &Arc<Self>,
        items: impl IntoIterator<Item = T>,
        chunk: P,
        skip_stale: bool,
        work: F,
    ) -> Result<(), RegionAccessError>
    where
        T: Send + 'static,
        P: Fn(&T) -> Option<Vector2<i32>> + Send + Sync + 'static,
        F: Fn(&Arc<Self>, Vec<T>) + Send + Sync + 'static,
    {
        let batches = self
            .collect_region_batches(items, &chunk, skip_stale)
            .await?;
        self.dispatch_batches(
            batches.into_values(),
            Arc::new(chunk),
            skip_stale,
            Arc::new(move |world: &Arc<Self>, items: Vec<T>| {
                work(world, items);
                0
            }),
        )
        .await
        .map(|_| ())
    }

    /// Shares CPU jobs between small regions without sharing their locks.
    // ASYNC: Busy regions wait for their turn without occupying a simulation worker.
    pub(super) async fn run_chunk_tick_batches<T, F, P>(
        self: &Arc<Self>,
        items: impl IntoIterator<Item = T>,
        chunk: P,
        work: F,
    ) -> Result<(), RegionAccessError>
    where
        T: Send + 'static,
        P: Fn(&T) -> Vector2<i32> + Send + Sync + 'static,
        F: Fn(&Arc<Self>, Vec<T>) + Send + Sync + 'static,
    {
        let batches = self
            .collect_region_batches(items, |item| Some(chunk(item)), false)
            .await?;
        let executor = CpuExecutor::shared(CpuWorkClass::Simulation)?;
        let workers = executor.current_num_threads();
        let chunk = Arc::new(move |item: &T| Some(chunk(item)));
        let work = Arc::new(move |world: &Arc<Self>, items: Vec<T>| {
            work(world, items);
            0
        });
        // Nested calls must keep the caller's reservations and dependency checks.
        if batches.len() <= workers * 2 || RegionContext::current().is_some() {
            return self
                .dispatch_batches(batches.into_values(), chunk, false, work)
                .await
                .map(|_| ());
        }

        let callbacks = batches.values().map(|(_, items)| items.len()).sum();
        let jobs = chunk_tick_jobs(batches.into_values(), callbacks, workers);
        let results = futures::future::join_all(jobs.into_iter().map(|job| {
            let world = self.clone();
            let work = work.clone();
            let chunk = chunk.clone();
            let executor = executor.clone();
            async move {
                if job.len() == 1 {
                    return world
                        .dispatch_batches(job, chunk, false, work)
                        .await
                        .map(|_| ());
                }
                let worker = world.clone();
                let callback = work.clone();
                let position = chunk.clone();
                let (busy, result) = executor
                    .run(move || worker.run_ready_chunk_batches(job, &*position, &*callback))
                    .await?;
                world.dispatch_batches(busy, chunk, false, work).await?;
                result
            }
        }))
        .await;
        for result in results {
            result?;
        }
        Ok(())
    }

    /// Runs batches whose regions are available now. The caller can retry
    /// the remaining batches once their regions are free or their routes change.
    pub(super) fn run_ready_chunk_batches<T>(
        self: &Arc<Self>,
        mut job: Vec<RegionBatch<T>>,
        chunk: &impl Fn(&T) -> Option<Vector2<i32>>,
        work: &impl Fn(&Arc<Self>, Vec<T>) -> usize,
    ) -> (Vec<RegionBatch<T>>, Result<(), RegionAccessError>) {
        let mut result = Ok(());
        job.retain_mut(|(route, items)| {
            // A failed callback must not discard the other regions in this job.
            let attempt = catch_unwind(AssertUnwindSafe(|| {
                let scheduler = self.regions().scheduler(*route)?;
                scheduler.owner().try_run(|_| {
                    if self
                        .regions()
                        .covers_chunks(*route, items.iter().filter_map(chunk))
                    {
                        work(self, std::mem::take(items));
                    }
                })?;
                Ok(!items.is_empty())
            }))
            .unwrap_or_else(|_| Err(SchedulerError::Backend("CPU job panicked".into())));
            match attempt {
                Ok(busy) => busy,
                Err(SchedulerError::Stopped | SchedulerError::StaleRegion { .. })
                    if !items.is_empty()
                        && !self.regions().is_closed()
                        && !self.regions().is_current(*route) =>
                {
                    true
                }
                Err(err) => {
                    result = Err(RegionAccessError::from(err));
                    false
                }
            }
        });
        (job, result)
    }

    pub(super) async fn collect_region_batches<T, P>(
        &self,
        items: impl IntoIterator<Item = T>,
        chunk: P,
        skip_stale: bool,
    ) -> Result<FxHashMap<RegionDomainId, RegionBatch<T>>, RegionAccessError>
    where
        P: Fn(&T) -> Option<Vector2<i32>>,
    {
        let mut routes = FxHashMap::default();
        let items: Vec<_> = items
            .into_iter()
            .filter_map(|item| {
                let pos = chunk(&item)?;
                routes.entry(pos).or_insert(None);
                Some((pos, item))
            })
            .collect();
        if items.is_empty() {
            return Ok(FxHashMap::default());
        }
        self.regions().resolve_routes(&mut routes);
        if routes.values().any(Option::is_none) {
            self.level
                .maintain_regions_for(
                    routes
                        .iter()
                        .filter_map(|(chunk, route)| route.is_none().then_some(*chunk)),
                )
                .await?;
            self.regions().resolve_routes(&mut routes);
        }
        let mut batches = FxHashMap::default();
        for (chunk, item) in items {
            let Some(route) = routes[&chunk] else {
                if skip_stale || !self.level.is_chunk_loaded(&chunk) {
                    continue;
                }
                return Err(RegionAccessError::Unavailable {
                    x: chunk.x,
                    z: chunk.y,
                });
            };
            batches
                .entry(route.id)
                .or_insert_with(|| (route, Vec::new()))
                .1
                .push(item);
        }
        Ok(batches)
    }

    async fn dispatch_batches<T, F, P>(
        self: &Arc<Self>,
        batches: impl IntoIterator<Item = RegionBatch<T>>,
        chunk: Arc<P>,
        skip_stale: bool,
        work: Arc<F>,
    ) -> Result<usize, RegionAccessError>
    where
        T: Send + 'static,
        P: Fn(&T) -> Option<Vector2<i32>> + Send + Sync + 'static,
        F: Fn(&Arc<Self>, Vec<T>) -> usize + Send + Sync + 'static,
    {
        let executor = CpuExecutor::shared(CpuWorkClass::Simulation)?;
        let position = chunk.clone();
        let run = Arc::new(
            move |world: &Arc<Self>, context: &RegionContext, items: Vec<T>| {
                // A region can lose a chunk without retiring. Check the whole
                // batch before running its first callback so a retry is safe.
                if skip_stale
                    || world
                        .regions()
                        .covers_chunks(context.route(), items.iter().filter_map(&*position))
                {
                    Ok(Ok(work(world, items)))
                } else {
                    Ok(Err(items))
                }
            },
        );
        let mut batches: Vec<_> = batches.into_iter().collect();
        let mut total = 0;
        while !batches.is_empty() {
            let jobs = batches.into_iter().map(|(route, items)| {
                self.run_tick_group(vec![route], items, &executor, run.clone())
            });
            let mut retry = Vec::new();
            for result in futures::future::join_all(jobs).await {
                match result? {
                    RegionGroupResult::Finished(Ok(count)) => total += count,
                    RegionGroupResult::Retired(items) | RegionGroupResult::Finished(Err(items)) => {
                        retry.extend(items);
                    }
                }
            }
            if skip_stale || retry.is_empty() {
                break;
            }
            retry.retain(|item| chunk(item).is_some_and(|pos| self.level.is_chunk_loaded(&pos)));
            batches = self
                .collect_region_batches(retry, &*chunk, false)
                .await?
                .into_values()
                .collect();
        }
        Ok(total)
    }
}

#[derive(Clone, Debug, Error)]
pub enum RegionAccessError {
    #[error("Chunk {x}, {z} has no published region")]
    Unavailable { x: i32, z: i32 },
    #[error("Position is outside the current region")]
    OutsideRegion,
    #[error(transparent)]
    Scheduler(#[from] SchedulerError),
}

impl RegionAccessError {
    pub(crate) const fn can_skip_turn(&self) -> bool {
        matches!(
            self,
            Self::Unavailable { .. }
                | Self::Scheduler(
                    SchedulerError::StaleRegion { .. }
                        | SchedulerError::RegionBusy { .. }
                        | SchedulerError::QueueFull { .. }
                        | SchedulerError::QueueBytesFull { .. }
                )
        )
    }

    pub(crate) const fn is_owner_unavailable(&self) -> bool {
        matches!(
            self,
            Self::Unavailable { .. }
                | Self::Scheduler(SchedulerError::Stopped | SchedulerError::StaleRegion { .. })
        )
    }
}

/// Schedules access to a world by block position.
///
/// Obtain a handle from [`World::handle`]. Each call to [`Self::run_at`]
/// looks up the region again because loading or unloading chunks can
/// change region boundaries between calls.
#[derive(Clone)]
pub struct WorldHandle {
    world: Arc<World>,
}

impl WorldHandle {
    pub(crate) const fn new(world: Arc<World>) -> Self {
        Self { world }
    }

    /// Runs a synchronous callback in the region containing `position`.
    ///
    /// Waiting for the region leaves the simulation workers free. Once the
    /// callback starts, it keeps the region locked until it returns, even if
    /// the caller stops waiting for the result.
    ///
    /// This does not load chunks. If no region covers the position, the call
    /// returns [`RegionAccessError::Unavailable`] without running the callback.
    pub async fn run_at<T, F>(&self, position: BlockPos, work: F) -> Result<T, RegionAccessError>
    where
        T: Send + 'static,
        F: FnOnce(&RegionWorld) -> Result<T, RegionAccessError> + Send + 'static,
    {
        let chunk = position.chunk_position();
        let mut pending = Some(work);
        loop {
            let scheduler =
                self.world
                    .regions()
                    .scheduler_at(chunk)
                    .ok_or(RegionAccessError::Unavailable {
                        x: chunk.x,
                        z: chunk.y,
                    })?;
            let result = scheduler
                .run_sync(0, |context| {
                    // A region can lose a cell without retiring its scheduler.
                    if self.world.regions().region_at(chunk) != Some(context.route()) {
                        return None;
                    }
                    let work = pending.take()?;
                    let operation = || {
                        work(&RegionWorld {
                            world: self.world.clone(),
                            context: context.clone(),
                        })
                    };
                    Some(
                        if tokio::runtime::Handle::try_current().is_ok_and(|handle| {
                            handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread
                        }) {
                            tokio::task::block_in_place(operation)
                        } else {
                            operation()
                        },
                    )
                })
                .await;
            let retired =
                || pending.is_some() && !self.world.regions().is_current(scheduler.route());
            match result {
                Ok(Some(result)) => return result,
                Ok(None) => {}
                Err(SchedulerError::Stopped | SchedulerError::StaleRegion { .. }) if retired() => {}
                Err(error) => return Err(error.into()),
            }
        }
    }
}

/// Provides block access within the region selected by [`WorldHandle::run_at`].
///
/// A callback can query several positions in the same region. Access to a
/// position outside it returns [`RegionAccessError::OutsideRegion`]. Operations
/// that affect more than one region need to acquire all of them together.
pub struct RegionWorld {
    world: Arc<World>,
    context: RegionContext,
}

impl RegionWorld {
    #[must_use]
    pub fn route(&self) -> RegionRoute {
        self.context.route()
    }

    fn check_position(&self, position: BlockPos) -> Result<(), RegionAccessError> {
        let chunk = position.chunk_and_chunk_relative_position().0;
        if self.world.regions().region_at(chunk) != Some(self.route()) {
            return Err(RegionAccessError::OutsideRegion);
        }
        Ok(())
    }

    /// Reads the block at `position`. Returns `Ok(None)` for an unloaded chunk
    /// or a position outside the build limits within this region.
    pub fn block_state(
        &self,
        position: BlockPos,
    ) -> Result<Option<BlockStateId>, RegionAccessError> {
        self.check_position(position)?;
        Ok(self.world.regions().step(&self.context, || {
            self.world.get_block_state_id_if_loaded(&position)
        })?)
    }

    /// Changes a loaded block and runs the callbacks requested by `flags`.
    ///
    /// The write finishes before placement and neighbor callbacks run.
    /// A plugin can then access the region again as part of the same operation.
    pub fn set_block_state(
        &self,
        position: BlockPos,
        state: BlockStateId,
        flags: BlockFlags,
    ) -> Result<Option<BlockStateId>, RegionAccessError> {
        self.check_position(position)?;
        if !self.world.is_in_build_limit(position) {
            return Ok(None);
        }
        let previous = self.world.regions().step(&self.context, || {
            self.world.write_block_state_if(&position, state, |_| true)
        })?;
        Ok(previous.map(|previous| {
            self.world
                .on_block_state_set(&position, previous, state, flags)
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn queued_transfer_rechecks_stopped_owners_before_running() -> Result<(), SchedulerError>
    {
        let [source, destination] = [1, 2].map(|id| {
            RegionOwner::new(
                RegionRoute {
                    id: RegionDomainId::new(id),
                    generation: 1,
                },
                (),
            )
        });
        let (context, retained) = RegionOwner::run_group(
            vec![source.clone(), destination.clone()],
            |context| async move {
                let retained = context.retain()?;
                Ok((context, retained))
            },
        )
        .await?;
        let peer = if context.route() == source.route() {
            destination
        } else {
            source
        };
        peer.stop();
        assert!(matches!(
            execute_transfer(&context, retained, || panic!("transfer ran after stop")),
            Err(SchedulerError::Stopped)
        ));
        peer.join().await?;
        Ok(())
    }

    #[test]
    fn small_regions_share_jobs_and_large_regions_run_alone() {
        let batches = (0..=500).map(|id| {
            let route = RegionRoute {
                id: RegionDomainId::new(id),
                generation: 1,
            };
            (route, vec![id; if id == 250 { 300 } else { 5 }])
        });
        let jobs = chunk_tick_jobs(batches, 2800, 8);
        assert!(jobs.len() <= 17);
        let mut regions = Vec::new();
        for job in jobs {
            for (route, items) in &job {
                if items.len() == 300 {
                    assert_eq!(job.len(), 1);
                }
                assert_eq!(route.id, RegionDomainId::new(items[0]));
                regions.push(items[0]);
            }
        }
        regions.sort_unstable();
        assert_eq!(regions, (0..=500).collect::<Vec<_>>());
    }
}
