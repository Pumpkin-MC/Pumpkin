//! Runs world operations after locking the regions they can access.
//!
//! Entity jobs wait for the regions they need, then check whether the entity moved.
//! Small chunk tick batches can share a worker. The worker locks one region at a time
//! and leaves busy regions for the async caller to retry.

use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::Arc,
};

use futures::FutureExt;
use pumpkin_data::BlockStateId;
use pumpkin_scheduler::{
    CpuExecutor, CpuWorkClass, RegionContext, RegionDomainId, RegionOwner, RegionRoute,
    SchedulerError,
};
use pumpkin_util::math::boundingbox::BoundingBox;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector2::Vector2;
use pumpkin_world::world::BlockFlags;
use rustc_hash::FxHashMap;
use thiserror::Error;

use super::World;
use crate::entity::{EntityBase, player::Player};

type RegionBatch<T> = (RegionRoute, Vec<T>);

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
        for id in super::entity_islands::links_of(entity.as_ref()) {
            if let Some(linked) = world.get_entity_by_id(id) {
                let linked_world = linked.get_entity().world.load_full();
                if let Some(route) = linked_world
                    .regions()
                    .published_region_for_member(linked.get_entity().region_member())
                {
                    owners.insert(route.id, linked_world.regions().owner(route)?);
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

    pub(crate) async fn run_entity_transition<T, F>(
        self: &Arc<Self>,
        entity: Arc<dyn EntityBase>,
        destination: Arc<Self>,
        position: BlockPos,
        extra: Vec<Arc<dyn EntityBase>>,
        mut work: F,
    ) -> Result<Option<T>, RegionAccessError>
    where
        T: Send + 'static,
        F: FnOnce(&Arc<Self>, &Arc<dyn EntityBase>) -> T + Send + 'static,
    {
        let chunk = position.chunk_position();
        if destination.regions().region_at(chunk).is_none() && RegionContext::current().is_none() {
            destination.level.maintain_regions_for([chunk]).await?;
        }
        if destination.regions().region_at(chunk).is_none() {
            return Err(RegionAccessError::Unavailable {
                x: chunk.x,
                z: chunk.y,
            });
        }
        let executor = CpuExecutor::shared(CpuWorkClass::Simulation)?;
        loop {
            if entity.get_entity().is_removed()
                || !Arc::ptr_eq(&entity.get_entity().world.load(), self)
            {
                return Ok(None);
            }
            let owners = transfer_owners(&entity, &destination, position, &extra)?;
            let world = self.clone();
            let moving = entity.clone();
            let target = destination.clone();
            let extra = extra.clone();
            let result = RegionOwner::run_group_on(owners, &executor, move |context| {
                if moving.get_entity().is_removed()
                    || !Arc::ptr_eq(&moving.get_entity().world.load(), &world)
                {
                    return Ok(Ok(None));
                }
                let required = transfer_owners(&moving, &target, position, &extra)?;
                if required
                    .iter()
                    .any(|owner| !context.contains_route(owner.route()))
                {
                    return Ok(Err(work));
                }
                Ok(Ok(Some(work(&world, &moving))))
            })
            .await?;
            match result {
                Ok(result) => return Ok(result),
                Err(pending) => work = pending,
            }
        }
    }

    pub(crate) async fn with_entity_transition<T, F, Fut>(
        self: &Arc<Self>,
        entity: Arc<dyn EntityBase>,
        destination: Arc<Self>,
        position: BlockPos,
        extra: Vec<Arc<dyn EntityBase>>,
        mut work: F,
    ) -> Result<Option<T>, RegionAccessError>
    where
        T: Send,
        F: FnOnce() -> Fut + Send,
        Fut: std::future::Future<Output = T> + Send,
    {
        let chunk = position.chunk_position();
        if destination.regions().region_at(chunk).is_none()
            && !RegionContext::current()
                .is_some_and(|context| destination.regions().contains_context(&context))
        {
            destination.level.maintain_regions_for([chunk]).await?;
        }
        if destination.regions().region_at(chunk).is_none() {
            return Err(RegionAccessError::Unavailable {
                x: chunk.x,
                z: chunk.y,
            });
        }
        loop {
            if entity.get_entity().is_removed()
                || !Arc::ptr_eq(&entity.get_entity().world.load(), self)
            {
                return Ok(None);
            }
            let owners = transfer_owners(&entity, &destination, position, &extra)?;
            let entity = &entity;
            let destination = &destination;
            let extra = &extra;
            let result = RegionOwner::run_group(owners, |context| async move {
                let _invocation = context.retain()?;
                if entity.get_entity().is_removed()
                    || !Arc::ptr_eq(&entity.get_entity().world.load(), self)
                {
                    return Ok(Ok(None));
                }
                let required = transfer_owners(entity, destination, position, extra)?;
                if required
                    .iter()
                    .any(|owner| !context.contains_route(owner.route()))
                {
                    return Ok(Err(work));
                }
                Ok(Ok(Some(work().await)))
            })
            .await?;
            match result {
                Ok(result) => return Ok(result),
                Err(pending) => work = pending,
            }
        }
    }

    pub(crate) async fn run_region_groups<T, R, F>(
        self: &Arc<Self>,
        items: Vec<(Vec<RegionRoute>, T)>,
        work: F,
    ) -> Result<Vec<R>, RegionAccessError>
    where
        T: Send + 'static,
        R: Send + 'static,
        F: Fn(&Arc<Self>, RegionContext, Vec<T>) -> Result<R, SchedulerError>
            + Send
            + Sync
            + 'static,
    {
        if self.regions().is_closed() {
            return Err(SchedulerError::Stopped.into());
        }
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
        let executor = CpuExecutor::shared(CpuWorkClass::Simulation)?;
        let work = Arc::new(work);
        let results = futures::future::join_all(groups.into_values().map(|(routes, items)| {
            let world = self.clone();
            let executor = executor.clone();
            let work = work.clone();
            async move {
                let owners = routes
                    .into_values()
                    .map(|route| world.regions().owner(route))
                    .collect::<Result<Vec<_>, _>>()?;
                RegionOwner::run_group_on(owners, &executor, move |context| {
                    work(&world, context, items)
                })
                .await
            }
        }))
        .await;
        results
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub(crate) async fn run_region_job<T, F>(
        self: &Arc<Self>,
        routes: Vec<RegionRoute>,
        work: F,
    ) -> Result<T, RegionAccessError>
    where
        T: Send + 'static,
        F: FnOnce(Arc<Self>, RegionContext) -> Result<T, SchedulerError> + Send + 'static,
    {
        let owners = routes
            .into_iter()
            .map(|route| self.regions().owner(route))
            .collect::<Result<Vec<_>, _>>()?;
        let executor = CpuExecutor::shared(CpuWorkClass::Simulation)?;
        let world = self.clone();
        Ok(
            RegionOwner::run_group_on(owners, &executor, move |context| work(world, context))
                .await?,
        )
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
        if self.regions().region_at(pos).is_none() {
            if RegionContext::current().is_some() {
                return Err(RegionAccessError::Unavailable { x: pos.x, z: pos.y });
            }
            self.level.maintain_regions_for([pos]).await?;
        }
        let route = self
            .regions()
            .region_at(pos)
            .ok_or(RegionAccessError::Unavailable { x: pos.x, z: pos.y })?;
        self.run_region_job(vec![route], move |world, _| Ok(work(world)))
            .await
    }

    fn player_chunk_routes(&self, player: &Player, chunks: &[Vector2<i32>]) -> Vec<RegionRoute> {
        let mut routes = FxHashMap::default();
        if let Some(route) = self
            .regions()
            .published_region_for_member(player.get_entity().region_member())
            .or_else(|| {
                self.regions()
                    .region_for_member(player.get_entity().region_member())
            })
        {
            routes.insert(route.id, route);
        }
        for &chunk in chunks {
            if let Some(route) = self.regions().region_at(chunk) {
                routes.insert(route.id, route);
            }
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
        routes.into_values().collect()
    }

    /// Runs a player completion after locking its current region and the affected chunks.
    /// If a region is replaced while waiting, retry before starting the callback.
    pub(crate) async fn run_player_chunk_job<T, F>(
        self: &Arc<Self>,
        player: Arc<Player>,
        chunks: Vec<Vector2<i32>>,
        work: F,
    ) -> Result<Option<T>, RegionAccessError>
    where
        T: Send + 'static,
        F: FnOnce(Arc<Self>, Arc<Player>) -> T + Send + 'static,
    {
        let executor = CpuExecutor::shared(CpuWorkClass::Simulation)?;
        let mut work = Some(work);
        loop {
            if self.regions().is_closed()
                || !Arc::ptr_eq(&player.world(), self)
                || player.client.closed()
            {
                return Ok(None);
            }
            let routes = self.player_chunk_routes(&player, &chunks);
            if routes.is_empty() {
                self.level
                    .maintain_regions_for(chunks.iter().copied())
                    .await?;
            }
            let routes = self.player_chunk_routes(&player, &chunks);
            let retired = |error: &SchedulerError| {
                matches!(
                    error,
                    SchedulerError::Stopped | SchedulerError::StaleRegion { .. }
                ) && routes
                    .iter()
                    .any(|&route| !self.regions().is_current(route))
            };
            let owners = match routes
                .iter()
                .map(|&route| self.regions().owner(route))
                .collect::<Result<Vec<_>, _>>()
            {
                Ok(owners) => owners,
                Err(error) if retired(&error) => {
                    self.maintain_regions().await?;
                    continue;
                }
                Err(error) => return Err(error.into()),
            };
            let result = RegionOwner::run_group(owners, |context| {
                let retained = context.retain();
                let work = &mut work;
                let world = self.clone();
                let selected = player.clone();
                let checking = chunks.clone();
                let executor = executor.clone();
                async move {
                    let retained = retained?;
                    let callback = work.take().ok_or(SchedulerError::InactiveRegionContext)?;
                    executor
                        .run(move || {
                            let _retained = retained;
                            context.execute(|| {
                                if world.regions().is_closed()
                                    || !Arc::ptr_eq(&selected.world(), &world)
                                    || selected.client.closed()
                                {
                                    return Ok(Ok(None));
                                }
                                let required = world.player_chunk_routes(&selected, &checking);
                                if required.is_empty()
                                    || required.iter().any(|&route| !context.contains_route(route))
                                {
                                    return Ok(Err(callback));
                                }
                                Ok(Ok(Some(callback(world, selected))))
                            })
                        })
                        .await?
                }
            })
            .await;
            match result {
                Ok(Ok(result)) => return Ok(result),
                Ok(Err(callback)) => work = Some(callback),
                Err(error) if work.is_some() && retired(&error) => {
                    self.maintain_regions().await?;
                }
                Err(error) => return Err(error.into()),
            }
        }
    }

    pub(crate) async fn run_player_batches<F>(
        self: &Arc<Self>,
        players: Vec<Arc<Player>>,
        work: F,
    ) -> Result<(), RegionAccessError>
    where
        F: Fn(&Arc<Self>, Arc<Player>) + Send + Sync + 'static,
    {
        self.run_batches(
            players,
            |player| {
                Arc::ptr_eq(&player.world(), self).then(|| player.get_entity().chunk_pos.load())
            },
            true,
            move |world, player| {
                // Teleports can move a player while this batch waits for admission.
                if Arc::ptr_eq(&player.world(), world)
                    && RegionContext::current().is_some_and(|context| {
                        world
                            .regions()
                            .region_at(player.get_entity().chunk_pos.load())
                            == Some(context.route())
                    })
                {
                    work(world, player);
                }
            },
        )
        .await
    }

    /// Locks every region in the world for gameplay whose affected area cannot be determined.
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
        let routes = self.regions().routes();
        if routes.is_empty() {
            return self.run_simulation(work).await.map_err(Into::into);
        }
        self.run_region_job(routes, move |world, _| Ok(work(world)))
            .await
    }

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

    /// Runs each region's batch in order, then waits for all batches before returning.
    pub(crate) async fn run_region_batches<T, F, P>(
        self: &Arc<Self>,
        items: impl IntoIterator<Item = T>,
        chunk: P,
        work: F,
    ) -> Result<(), RegionAccessError>
    where
        T: Send + 'static,
        P: Fn(&T) -> Vector2<i32>,
        F: Fn(&Arc<Self>, T) + Send + Sync + 'static,
    {
        self.run_batches(items, |item| Some(chunk(item)), false, work)
            .await
    }

    async fn run_batches<T, F, P>(
        self: &Arc<Self>,
        items: impl IntoIterator<Item = T>,
        chunk: P,
        skip_stale: bool,
        work: F,
    ) -> Result<(), RegionAccessError>
    where
        T: Send + 'static,
        P: Fn(&T) -> Option<Vector2<i32>>,
        F: Fn(&Arc<Self>, T) + Send + Sync + 'static,
    {
        let batches = self
            .collect_region_batches(items, chunk, skip_stale)
            .await?;
        self.dispatch_batches(batches.into_values(), skip_stale, Arc::new(work))
            .await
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
        P: Fn(&T) -> Vector2<i32>,
        F: Fn(&Arc<Self>, T) + Send + Sync + 'static,
    {
        let batches = self
            .collect_region_batches(items, |item| Some(chunk(item)), false)
            .await?;
        let executor = CpuExecutor::shared(CpuWorkClass::Simulation)?;
        let workers = executor.current_num_threads();
        let work = Arc::new(work);
        // Nested calls must keep the caller's reservations and dependency checks.
        if batches.len() <= workers * 2 || RegionContext::current().is_some() {
            return self
                .dispatch_batches(batches.into_values(), false, work)
                .await;
        }

        let callbacks = batches.values().map(|(_, items)| items.len()).sum();
        let jobs = chunk_tick_jobs(batches.into_values(), callbacks, workers);
        let results = futures::future::join_all(jobs.into_iter().map(|job| {
            let world = self.clone();
            let work = work.clone();
            let executor = executor.clone();
            async move {
                if job.len() == 1 {
                    return world.dispatch_batches(job, false, work).await;
                }
                let worker = world.clone();
                let callback = work.clone();
                let (busy, result) = executor
                    .run(move || worker.run_ready_chunk_ticks(job, &*callback))
                    .await?;
                world.dispatch_batches(busy, false, work).await?;
                result
            }
        }))
        .await;
        for result in results {
            result?;
        }
        Ok(())
    }

    fn run_ready_chunk_ticks<T>(
        self: &Arc<Self>,
        mut job: Vec<RegionBatch<T>>,
        work: &impl Fn(&Arc<Self>, T),
    ) -> (Vec<RegionBatch<T>>, Result<(), RegionAccessError>) {
        let mut result = Ok(());
        job.retain_mut(|(route, items)| {
            // A failed callback must not discard the other regions in this job.
            let attempt = catch_unwind(AssertUnwindSafe(|| {
                let owner = self.regions().owner(*route)?;
                let Some(session) = owner.begin(*route).now_or_never() else {
                    return Ok(true);
                };
                let session = session?;
                owner.invoke(&session.context(), || {
                    for item in items.drain(..) {
                        work(self, item);
                    }
                })?;
                Ok(false)
            }))
            .unwrap_or_else(|_| Err(SchedulerError::Backend("CPU job panicked".into())));
            match attempt {
                Ok(busy) => busy,
                Err(err) => {
                    result = Err(RegionAccessError::from(err));
                    false
                }
            }
        });
        (job, result)
    }

    async fn collect_region_batches<T, P>(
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
                if skip_stale {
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

    async fn dispatch_batches<T, F>(
        self: &Arc<Self>,
        batches: impl IntoIterator<Item = RegionBatch<T>>,
        skip_stale: bool,
        work: Arc<F>,
    ) -> Result<(), RegionAccessError>
    where
        T: Send + 'static,
        F: Fn(&Arc<Self>, T) + Send + Sync + 'static,
    {
        let executor = CpuExecutor::shared(CpuWorkClass::Simulation)?;
        let results = futures::future::join_all(batches.into_iter().map(|(route, items)| {
            let executor = executor.clone();
            let world = self.clone();
            let work = work.clone();
            async move {
                let result = async {
                    let owner = world.regions().owner(route)?;
                    let world = world.clone();
                    owner
                        .run_on(route, &executor, move |_| {
                            for item in items {
                                work(&world, item);
                            }
                            Ok(())
                        })
                        .await
                }
                .await;
                if skip_stale
                    && matches!(
                        result,
                        Err(SchedulerError::Stopped | SchedulerError::StaleRegion { .. })
                    )
                    && !world.regions().is_current(route)
                {
                    Ok(())
                } else {
                    result
                }
            }
        }))
        .await;
        for result in results {
            result?;
        }
        Ok(())
    }
}

#[derive(Debug, Error)]
pub enum RegionAccessError {
    #[error("Chunk {x}, {z} has no published region")]
    Unavailable { x: i32, z: i32 },
    #[error("Position is outside the current region")]
    OutsideRegion,
    #[error(transparent)]
    Scheduler(#[from] SchedulerError),
}

impl RegionAccessError {
    pub(crate) const fn is_owner_unavailable(&self) -> bool {
        matches!(
            self,
            Self::Unavailable { .. }
                | Self::Scheduler(SchedulerError::Stopped | SchedulerError::StaleRegion { .. })
        )
    }
}

/// Runs world work while the relevant region is locked for the calling operation.
/// Callers receive owned results, so references to live state cannot outlast that access.
#[derive(Clone)]
pub struct WorldHandle {
    world: Arc<World>,
}

impl WorldHandle {
    pub(crate) const fn new(world: Arc<World>) -> Self {
        Self { world }
    }

    /// Locks the region containing a loaded position, then runs synchronous gameplay.
    ///
    /// Waiting does not occupy a simulation worker. Plugin callbacks run as part of the
    ///
    /// same operation. Cancelling the caller does not release the region until the closure
    /// finishes. The closure must not await, and this method does not load chunks.
    pub async fn run_at<T, F>(&self, position: BlockPos, work: F) -> Result<T, RegionAccessError>
    where
        T: Send + 'static,
        F: FnOnce(&RegionWorld) -> Result<T, RegionAccessError> + Send + 'static,
    {
        let chunk = position.chunk_and_chunk_relative_position().0;
        let route =
            self.world
                .regions()
                .region_at(chunk)
                .ok_or(RegionAccessError::Unavailable {
                    x: chunk.x,
                    z: chunk.y,
                })?;
        let owner = self.world.regions().owner(route)?;
        let world = self.world.clone();
        let invocation_owner = owner.clone();
        owner
            .run(route, move |context| async move {
                let operation = || {
                    invocation_owner.invoke(&context, || {
                        work(&RegionWorld {
                            world,
                            context: context.clone(),
                        })
                    })
                };
                if tokio::runtime::Handle::try_current().is_ok_and(|handle| {
                    handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread
                }) {
                    tokio::task::block_in_place(operation)
                } else {
                    operation()
                }
            })
            .await?
    }
}

/// Access to a region while it is locked for the calling operation.
///
/// Methods return owned values and never expose the underlying world or entities.
/// Position checks reject access outside that region. Effects reaching into neighboring
/// regions need those regions to be locked separately.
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

    pub fn block_state(
        &self,
        position: BlockPos,
    ) -> Result<Option<BlockStateId>, RegionAccessError> {
        self.check_position(position)?;
        Ok(self.world.regions().step(&self.context, || {
            self.world.get_block_state_id_if_loaded(&position)
        })?)
    }

    /// Writes a loaded block, then runs the existing placement and neighbor callbacks.
    /// Callbacks run outside the state step so plugin calls can re-enter the owner.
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
