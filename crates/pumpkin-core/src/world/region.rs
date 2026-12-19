//! Runs gameplay callbacks in the regions whose state they can read or change.
//!
//! For a block update, the block's position usually tells us which region to
//! lock. Moving a vehicle between worlds takes more work. The vehicle, its
//! passengers and the destination can all belong to different regions, and a
//! passenger can dismount while the transfer waits. The world checks the
//! group again after acquiring the locks and before calling the transfer code.
//!
//! # Access from outside a tick
//!
//! Use [`WorldHandle::run_at`] to work at a position in a loaded chunk. The
//! callback receives a [`RegionWorld`] for the duration of the call. This keeps
//! the region locked while the callback reads or changes blocks, even if a
//! plugin calls back into the world.

use std::sync::Arc;

use pumpkin_data::BlockStateId;
use pumpkin_scheduler::{
    CpuExecutor, CpuWorkClass, RegionContext, RegionOwner, RegionRoute, SchedulerError,
};
use pumpkin_util::math::position::BlockPos;
use pumpkin_world::world::BlockFlags;
use rustc_hash::FxHashMap;
use thiserror::Error;

use super::World;
use crate::entity::EntityBase;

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

impl World {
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
                self.level
                    .spawn_task(async move {
                        let Some(_ticket) = world.level.retain_chunk(target.chunk_position()).await
                        else {
                            return;
                        };
                        if entity.get_entity().teleport_revision() != request {
                            return;
                        }
                        let result = world
                            .run_entity_transition(
                                entity,
                                world.clone(),
                                target,
                                Vec::new(),
                                move |world, entity| {
                                    // A newer teleport may have won while we waited for either owner.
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
                    })
                    .ok_or(SchedulerError::Stopped)?;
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
                        .run(move || {
                            let _retained = retained;
                            context.execute(|| work(&world, &moving))
                        })
                        .await
                },
            )
            .await?;
        Ok(result.transpose()?)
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
                    if entity.get_entity().is_removed()
                        || !Arc::ptr_eq(&entity.get_entity().world.load(), self)
                    {
                        return Ok(None);
                    }
                    let required = transfer_owners(entity, destination, position, extra)?;
                    if required
                        .iter()
                        .any(|owner| !context.contains_route(owner.route()))
                    {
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
