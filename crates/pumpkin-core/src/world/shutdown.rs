use super::{OwnedSemaphorePermit, TRANSFER_PERMITS, Vector2, World};
use futures::{FutureExt, future::Shared};
use pumpkin_world::region::RegionDirectory;
use tokio::sync::oneshot;

pub(super) type CloseResult = Shared<oneshot::Receiver<Result<(), String>>>;

pub struct CloseCompletion(oneshot::Sender<Result<(), String>>);

impl CloseCompletion {
    pub(crate) fn finish(self, result: Result<(), String>) -> Result<(), String> {
        let _ = self.0.send(result.clone());
        result
    }
}

impl World {
    /// Saves the world and closes storage. Returns an error if the caller would wait on
    /// its own work or if a transfer or save is in progress.
    pub async fn shutdown(&self) -> Result<(), String> {
        RegionDirectory::check_can_drain().map_err(|err| err.to_string())?;
        if self.level.is_current_task() {
            return Err("A level task cannot shut down its own world".into());
        }
        if self
            .server
            .upgrade()
            .is_some_and(|server| server.plugin_manager.dispatching_callback())
        {
            return Err("Cannot shut down a world from a plugin callback".into());
        }
        let arrivals = match self
            .transfers
            .clone()
            .try_acquire_many_owned(TRANSFER_PERMITS)
        {
            Ok(permits) => permits,
            Err(tokio::sync::TryAcquireError::Closed) => return self.wait_for_close().await,
            Err(tokio::sync::TryAcquireError::NoPermits) => {
                return Err("Cannot shut down a world during a transfer or save".into());
            }
        };

        self.shutdown_admitted(arrivals).await
    }

    pub(crate) async fn shutdown_on_server_stop(&self) -> Result<(), String> {
        RegionDirectory::check_can_drain().map_err(|err| err.to_string())?;
        // Let transfers finish before taking either world's tick lock.
        let Ok(arrivals) = self
            .transfers
            .clone()
            .acquire_many_owned(TRANSFER_PERMITS)
            .await
        else {
            return self.wait_for_close().await;
        };
        self.shutdown_admitted(arrivals).await
    }

    fn start_close(&self) -> CloseCompletion {
        // Closing the semaphore wakes callers that need this receiver.
        let (send, receive) = oneshot::channel();
        assert!(self.close_result.set(receive.shared()).is_ok());
        self.transfers.close();
        CloseCompletion(send)
    }

    async fn wait_for_close(&self) -> Result<(), String> {
        self.close_result
            .get()
            .ok_or("World shutdown closed admission without publishing a result")?
            .clone()
            .await
            .map_err(|_| "World shutdown ended before storage closed")?
    }

    async fn shutdown_admitted(&self, arrivals: OwnedSemaphorePermit) -> Result<(), String> {
        // A registered world must finish closing even if the caller cancels.
        if let Some(server) = self.server.upgrade()
            && let Some(world) = server
                .worlds
                .load()
                .iter()
                .find(|world| std::ptr::eq(world.as_ref(), self))
                .cloned()
        {
            return server
                .finish_cleanup("world shutdown", async move {
                    world.finish_shutdown(arrivals).await
                })
                .await;
        }
        self.finish_shutdown(arrivals).await
    }

    async fn finish_shutdown(&self, arrivals: OwnedSemaphorePermit) -> Result<(), String> {
        let mut turn = self.turn.lock().await;
        let result = turn
            .finish()
            .await
            .map_err(|error| format!("World tick failed during shutdown: {error}"));
        let mut ticks = self.regional_ticks.lock().await;
        let drain = ticks
            .reap(None)
            .await
            .map_err(|error| format!("Regional tick failed during shutdown: {error}"));
        let closing = self.start_close();
        ticks.closed = true;
        drop(ticks);
        drop(arrivals);
        let save = self.save_for_shutdown().await;
        let close = self.close_storage().await;
        closing.finish(Self::combine_close_results([result, drain, close, save]))
    }

    pub(crate) fn combine_close_results(
        results: impl IntoIterator<Item = Result<(), String>>,
    ) -> Result<(), String> {
        results
            .into_iter()
            .filter_map(Result::err)
            .reduce(|first, next| format!("{first}. {next}"))
            .map_or(Ok(()), Err)
    }

    pub(crate) async fn save_for_unload(&self) -> Result<CloseCompletion, String> {
        if self.level.is_current_task() {
            return Err("A level task cannot unload its own world".into());
        }
        // Keep the world able to tick again if the save fails or the unload is cancelled.
        let mut turn = self
            .turn
            .try_lock()
            .map_err(|_| "Cannot unload a world during its tick")?;
        if turn.running() {
            return Err("Cannot unload a world during its tick".to_owned());
        }
        turn.finish().await.map_err(|err| err.to_string())?;
        let mut ticks = self
            .regional_ticks
            .try_lock()
            .map_err(|_| "Cannot unload a world during its tick")?;
        if ticks.closed {
            return Err("World is already unloading".to_owned());
        }
        // Transfers from other dimensions can bypass this world's tick lock.
        let _transfers = self
            .transfers
            .try_acquire_many(TRANSFER_PERMITS)
            .map_err(|_| "Cannot unload a world during a transfer or save")?;
        {
            let _registration = self
                .entity_registration
                .try_lock()
                .map_err(|_| "Cannot unload a world while membership is changing")?;
            let count = self.players.load().len() + self.players_in_credits.load().len();
            if count != 0 {
                return Err(format!("{count} players are still in this world"));
            }
        }
        turn.reap(&mut ticks).await.map_err(|err| err.to_string())?;
        self.save_for_shutdown().await?;
        let closing = self.start_close();
        ticks.closed = true;
        Ok(closing)
    }

    pub(super) async fn save_for_shutdown(&self) -> Result<(), String> {
        // Leave an unreadable dragon fight file intact when unloading the world.
        self.write_dimension_data(true).await
    }

    pub(crate) async fn close_storage(&self) -> Result<(), String> {
        // A pending portal can keep either world alive.
        self.release_pending_portals();
        let chunks: Vec<Vector2<i32>> = self
            .block_entities
            .iter()
            .map(|chunk_block_entities| *chunk_block_entities.key())
            .collect();
        for chunk_pos in chunks {
            self.save_block_entities(chunk_pos);
        }

        let poi = self
            .portal_poi
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .save_all()
            .map_err(|error| {
                format!(
                    "Failed to save points of interest in {}. {error}",
                    self.level.level_folder.poi_folder.display()
                )
            });
        Self::combine_close_results([self.level.close_storage().await, poi])
    }
}
