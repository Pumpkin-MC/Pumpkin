//! A late region resumes at its first unfinished phase with the original tick cutoff.

use super::{
    ChunkTick, DeferredRegions, GameplayStep, NextPhase, RegionAccessError, RegionRoute,
    RegionTickTime, RegionalTicks, SchedulerError, Server, TickData, TickResult, TickSnapshot,
    TurnRoutes, World, gameplay::PendingLightning, run_local, try_local_turn,
};
use crate::world::PendingWeather;
use rustc_hash::{FxHashMap, FxHashSet};
use std::{sync::Arc, time::Instant};

/// Keep the original tick lists until a worker can run the callbacks under the current routes.
pub(super) enum ChunkWork {
    Callbacks(TickData, i64),
    Running(i64),
    Weather(Option<PendingWeather>),
}

pub(super) struct ChunkCallbacks {
    pub(super) batches:
        FxHashMap<pumpkin_scheduler::RegionDomainId, pumpkin_world::region::RegionBatch<ChunkTick>>,
    revision: u64,
    pub(super) snapshot: Arc<pumpkin_world::region::RegionChunkRoutes>,
}

impl World {
    pub(super) fn try_tick_chunk_callbacks(
        self: &Arc<Self>,
        route: RegionRoute,
        data: &TickData,
        started: impl FnOnce(Arc<pumpkin_world::region::RegionChunkRoutes>),
    ) -> Result<bool, SchedulerError> {
        let scheduler = self.regions().scheduler(route)?;
        let result = scheduler.owner().try_run(|_| {
            let ticks = ChunkTick::regional(data);
            let snapshot = self.regions().tick_route_snapshot();
            if !ticks
                .clone()
                .all(|tick| snapshot.region_at(tick.chunk()) == Some(route))
            {
                return false;
            }
            started(snapshot);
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

    // ASYNC: Only defer callbacks once the worker confirms which region owns them.
    pub(super) async fn collect_single_region(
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
                        let result = world.try_tick_chunk_callbacks(route, data, |routes| {
                            let _ = send.send((*speed, routes));
                        });
                        match result {
                            Ok(true) => return Ok(ChunkWork::Running(*speed)),
                            Ok(false)
                            | Err(SchedulerError::StaleRegion { .. } | SchedulerError::Stopped) => {
                            }
                            Err(err) => return Err(err),
                        }
                    }
                    // Collecting again would advance the scheduled queues twice.
                    Ok(work)
                })
                .await?
        });

        let (speed, route_snapshot) = tokio::select! {
            biased;
            result = &mut collection => return Ok(result?),
            Ok(speed) = started => speed,
        };
        ticks
            .submit(
                Some(route_snapshot),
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

    // ASYNC: Random ticks do not pin their chunks, so only publish cells still loaded.
    pub(super) async fn chunk_callbacks(
        &self,
        data: &TickData,
    ) -> Result<ChunkCallbacks, RegionAccessError> {
        let revision = self.regions().revision();
        let snapshot = self.regions().tick_route_snapshot();
        let callbacks = ChunkTick::regional(data);
        if let Some(batches) =
            snapshot.group_by_region(callbacks.clone().map(|tick| (tick.chunk(), tick)))
        {
            return Ok(ChunkCallbacks {
                batches,
                revision,
                snapshot,
            });
        }
        let missing: FxHashSet<_> = callbacks
            .clone()
            .map(|tick| tick.chunk())
            .filter(|chunk| {
                snapshot.region_at(*chunk).is_none() && self.level.is_chunk_loaded(chunk)
            })
            .collect();
        if !missing.is_empty() {
            self.level.publish_tick_chunks(&missing).await?;
        }
        let revision = self.regions().revision();
        let snapshot = self.regions().tick_route_snapshot();
        let mut batches = FxHashMap::default();
        for tick in callbacks {
            let chunk = tick.chunk();
            if let Some(route) = snapshot.region_at(chunk) {
                batches
                    .entry(route.id)
                    .or_insert_with(|| (route, Vec::new()))
                    .1
                    .push(tick);
            } else if self.level.is_chunk_loaded(&chunk) {
                return Err(RegionAccessError::Unavailable {
                    x: chunk.x,
                    z: chunk.y,
                });
            }
        }
        Ok(ChunkCallbacks {
            batches,
            revision,
            snapshot,
        })
    }

    // ASYNC: Fluid and random ticks must wait for the region's block callbacks.
    pub(super) async fn tick_chunk_groups(
        self: &Arc<Self>,
        ticks: &mut RegionalTicks,
        deferred: &mut DeferredRegions,
        time: RegionTickTime,
        snapshot: Arc<TickSnapshot>,
    ) -> TickResult {
        let next = ticks.frames.len();
        let has_pending_spawner_ticks =
            !ticks.gameplay.pending().spawners.is_empty() || !ticks.gameplay.lightning.is_empty();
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
        let (batches, speed, revision, snapshot) = match work {
            ChunkWork::Weather(weather) => return self.finish_weather_and_spawning(weather).await,
            ChunkWork::Running(speed) => {
                return self.finish_chunk_groups(ticks, next, deferred, speed).await;
            }
            ChunkWork::Callbacks(data, speed) => {
                let callbacks = self.chunk_callbacks(&data).await?;
                (
                    callbacks.batches,
                    speed,
                    callbacks.revision,
                    callbacks.snapshot,
                )
            }
        };
        let (routes, batches): (Vec<_>, Vec<_>) = batches
            .into_values()
            .map(|(route, work)| (TurnRoutes::Local(route), work))
            .unzip();
        let world = self.clone();
        ticks
            .submit(
                Some(snapshot),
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
                            try_local_turn(world, route, |_, _| {
                                // A region can lose cells without changing its route.
                                if regions.revision() != revision
                                    && !regions
                                        .covers_chunks(route, batch.iter().map(ChunkTick::chunk))
                                {
                                    return Ok(false);
                                }
                                ChunkTick::apply_batch(world, batch.iter().cloned());
                                Ok(true)
                            })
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
            && ticks.gameplay.pending().spawners.is_empty()
            && ticks.gameplay.lightning.is_empty()
        {
            return self.tick_weather_and_spawning(active, speed).await;
        }
        let catching_up = !ticks.gameplay.pending().spawners.is_empty();
        if let Some(spawners) = self.prepare_special_spawners(true) {
            ticks.gameplay.pending().enqueue(spawners);
        }
        ticks.gameplay.world = Arc::downgrade(self);
        if catching_up {
            ticks.gameplay.replay(self, GameplayStep::Spawner).await?;
        }
        self.tick_deferred_weather(active, speed, spawn_passives, &ticks.gameplay.lightning)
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
    pub(super) async fn finish_late_tick(
        self: &Arc<Self>,
        server: &Arc<Server>,
        active: super::super::TickingChunks,
        phase: NextPhase,
        packet_tick: Option<(bool, Arc<TickSnapshot>)>,
        strikes: &PendingLightning,
    ) -> TickResult {
        let Some(deferred) = active.deferred.as_deref() else {
            return Err(SchedulerError::InactiveRegionContext.into());
        };
        if !matches!(phase, NextPhase::Entities) {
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
            self.tick_deferred_weather(active.clone(), speed, spawn_passives, strikes)
                .await?;
            self.flush_tick_blocks_except(deferred).await?;
            self.dispatch_block_events(&active).await?;
            let players = self.ticking_players(deferred);
            // A late turn must use the reduced chunk budget immediately.
            self.tick_players(server, &players, true, Some(Instant::now()))
                .await?;
        }
        let players = self.ticking_players(deferred);
        self.tick_entity_phases(server, players, active).await?;
        Ok(())
    }
}
