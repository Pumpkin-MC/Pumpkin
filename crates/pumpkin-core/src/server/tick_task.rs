//! A tick keeps running even if its caller stops waiting.

use super::Server;
use crate::world::region::RegionAccessError;
use pumpkin_scheduler::SchedulerError;
use std::{sync::Arc, time::Instant};
use tokio::task::JoinHandle;

pub type TickResult = Result<(), RegionAccessError>;

pub enum TickOrigin {
    Manual,
    Server,
}

#[derive(Default)]
pub struct TickTask {
    active: Option<ActiveTick>,
    pub(crate) failure: Option<RegionAccessError>,
}

struct ActiveTick {
    task: JoinHandle<TickResult>,
    started: Instant,
    warned: bool,
}

impl TickTask {
    pub(crate) const fn pending(&self) -> bool {
        self.active.is_some() || self.failure.is_some()
    }

    pub(crate) fn slow_turn(&mut self) -> Option<std::time::Duration> {
        let turn = self.active.as_mut()?;
        let elapsed = turn.started.elapsed();
        if turn.warned || elapsed < std::time::Duration::from_secs(1) {
            return None;
        }
        turn.warned = true;
        Some(elapsed)
    }

    pub(crate) fn running(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|turn| !turn.task.is_finished())
    }

    pub(crate) fn start(
        &mut self,
        server: &Server,
        started: Instant,
        task: impl Future<Output = TickResult> + Send + 'static,
    ) {
        debug_assert!(self.active.is_none());
        self.active = Some(ActiveTick {
            task: server.spawn_task(task),
            started,
            warned: false,
        });
    }

    pub(crate) async fn collect(&mut self) {
        if let Some(turn) = self.active.as_mut() {
            let result = (&mut turn.task)
                .await
                .unwrap_or_else(|error| Err(SchedulerError::Backend(error.to_string()).into()));
            self.active = None;
            self.failure = result.err();
        }
    }

    pub(crate) fn result(&mut self) -> TickResult {
        // Plugin loading or unloading can read the result first. Keep failures for the ticker
        // unless the turn was safe to skip.
        if self
            .failure
            .as_ref()
            .is_some_and(RegionAccessError::can_skip_turn)
        {
            self.failure.take().map_or(Ok(()), Err)
        } else {
            self.failure.clone().map_or(Ok(()), Err)
        }
    }

    pub(crate) async fn finish(&mut self) -> TickResult {
        self.collect().await;
        self.result()
    }
}

impl Server {
    pub(crate) fn check_tick_context(&self) -> Result<(), SchedulerError> {
        pumpkin_world::region::RegionDirectory::check_can_drain()?;
        if self.plugin_manager.dispatching_callback() {
            return Err(SchedulerError::Backend(
                "A plugin callback cannot wait for its own server tick".into(),
            ));
        }
        Ok(())
    }

    pub(super) async fn run_turn(
        self: &Arc<Self>,
        task: impl Future<Output = TickResult> + Send + 'static,
    ) -> TickResult {
        self.check_tick_context()?;
        let mut turn = self.turn.lock().await;
        turn.finish().await?;
        if self.tick_tasks.is_closed() {
            return Err(SchedulerError::Stopped.into());
        }
        turn.start(self, Instant::now(), task);
        turn.finish().await
    }
}
