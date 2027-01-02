//! A world tick keeps running through the final block flush even if the server stops waiting.

use super::{RegionTickTime, Server, World, entity_islands, regional::turn_result};
use crate::server::tick_task::{TickResult, TickTask};
use crate::world::region::RegionAccessError;
use std::{sync::Arc, time::Instant};

impl TickTask {
    pub(in crate::world) async fn reap(&mut self, ticks: &mut super::RegionalTicks) -> TickResult {
        ticks.record_result(self.result());
        self.failure = ticks.reap(None).await.err();
        self.result()
    }

    pub(super) async fn drain(&mut self, world: &World) -> TickResult {
        self.collect().await;
        let mut ticks = world.regional_ticks.lock().await;
        self.reap(&mut ticks).await
    }

    async fn wait_until(
        &mut self,
        world: &World,
        deadline: Instant,
    ) -> Result<bool, RegionAccessError> {
        if let Ok(result) = tokio::time::timeout_at(deadline.into(), self.finish()).await {
            return result.map(|()| true);
        }
        if let Some(elapsed) = self.slow_turn() {
            tracing::warn!(
                "World {} has been waiting {} ms to complete a tick",
                world.get_world_name(),
                elapsed.as_millis()
            );
        }
        Ok(false)
    }
}

impl World {
    pub(crate) fn independent_ticks(server: &Server) -> bool {
        server.advanced_config.world.region_tick_scheduler
            && !server.plugin_manager.has_loaded_plugins()
            && !entity_islands::plugins_observe_entity_ticks(&server.plugin_manager)
    }

    async fn tick_and_flush(
        self: &Arc<Self>,
        server: &Arc<Server>,
        time: Option<RegionTickTime>,
    ) -> TickResult {
        let tick = self.tick_at(server, time).await;
        let flush = self.flush_tick_blocks().await;
        turn_result([tick, flush])
    }

    // Canceling a running tick could skip later phases or repeat movement on retry.
    pub(crate) async fn scheduled_tick(
        self: &Arc<Self>,
        server: &Arc<Server>,
        time: RegionTickTime,
    ) -> TickResult {
        let deadline = time.now + time.interval;
        let Ok(mut turn) = tokio::time::timeout_at(deadline.into(), self.turn.lock()).await else {
            return Ok(());
        };
        let independent = Self::independent_ticks(server);
        if !independent {
            turn.drain(self).await?;
        } else if turn.pending()
            && (!turn.wait_until(self, deadline).await? || Instant::now() >= deadline)
        {
            return Ok(());
        }
        let world = self.clone();
        let ticking = server.clone();
        turn.start(server, time.now, async move {
            world
                .tick_and_flush(&ticking, independent.then_some(time))
                .await
        });
        if !independent {
            return turn.finish().await;
        }
        turn.wait_until(self, deadline).await.map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::ai::test_support;
    use pumpkin_data::dimension::Dimension;
    use pumpkin_scheduler::SchedulerError;
    use std::time::Duration;

    #[tokio::test]
    async fn an_empty_world_turn_can_wait_for_maintenance_without_blocking_the_server()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::server_with(&folder, |config| {
            config.world.region_tick_scheduler = true;
            config.player_data.save_player_data = true;
            config.player_data.save_player_cron_interval = 0;
        })
        .await?;
        server.scheduled_functions.schedule(
            "later".into(),
            u64::MAX,
            "test:later".into(),
            false,
            false,
        );
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let turn = world.turn.lock().await;
        let now = Instant::now();
        tokio::time::timeout(
            Duration::from_secs(1),
            server.tick_at(Some(RegionTickTime {
                now,
                scheduled: now,
                interval: Duration::from_millis(10),
            })),
        )
        .await??;
        drop(turn);
        assert_eq!(server.scheduled_functions.get_event_ids(), ["later"]);
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn an_unload_cannot_hide_a_fatal_world_turn_from_the_ticker()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::regional_server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let mut turn = world.turn.lock().await;
        turn.start(&server, Instant::now(), async {
            Err(pumpkin_scheduler::SchedulerError::Backend("failed turn".into()).into())
        });
        while turn.running() {
            tokio::task::yield_now().await;
        }
        drop(turn);
        assert!(world.save_for_unload().await.is_err());
        assert!(world.finish_regional_ticks().await.is_err());
        let now = Instant::now();
        let result = server
            .tick_at(Some(RegionTickTime {
                now,
                scheduled: now,
                interval: Duration::from_millis(50),
            }))
            .await;
        assert!(matches!(
            result,
            Err(RegionAccessError::Scheduler(SchedulerError::Backend(_)))
        ));
        server.shutdown().await;
        Ok(())
    }
}
