use std::{
    collections::VecDeque,
    sync::{Condvar, Mutex as StdMutex, OnceLock},
    time::{Duration, Instant},
};

const NATIVE_EXPORT_IDLE_TIMEOUT: Duration = Duration::from_secs(10);

pub(super) type NativeExportJob = Box<dyn FnOnce() + Send + 'static>;

#[derive(Default)]
struct NativeExportPoolState {
    queue: VecDeque<NativeExportJob>,
    idle: usize,
}

/// Dedicated on-demand thread pool for concurrent native WIT exports.
///
/// Keeping native exports off Tokio's bounded blocking pool prevents starvation deadlocks when
/// exports block waiting on host imports that themselves dispatch onto Tokio's blocking pool
/// (`spawn_blocking`). Idle workers stay alive briefly to avoid per-call thread creation overhead.
pub(super) struct NativeExportPool {
    state: StdMutex<NativeExportPoolState>,
    available: Condvar,
}

impl NativeExportPool {
    pub(super) fn global() -> &'static Self {
        static POOL: OnceLock<NativeExportPool> = OnceLock::new();
        POOL.get_or_init(|| Self {
            state: StdMutex::new(NativeExportPoolState::default()),
            available: Condvar::new(),
        })
    }

    pub(super) fn submit(&'static self, job: NativeExportJob) -> std::io::Result<()> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.idle > state.queue.len() {
            state.queue.push_back(job);
            self.available.notify_one();
            return Ok(());
        }
        drop(state);
        std::thread::Builder::new()
            .name("native-wit-export".to_owned())
            .spawn(move || {
                job();
                self.worker_loop();
            })?;
        Ok(())
    }

    fn worker_loop(&'static self) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        loop {
            if let Some(job) = state.queue.pop_front() {
                drop(state);
                job();
                state = self
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                continue;
            }
            let deadline = Instant::now() + NATIVE_EXPORT_IDLE_TIMEOUT;
            state.idle += 1;
            let timed_out = loop {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    break true;
                }
                let (next_state, wait_result) = self
                    .available
                    .wait_timeout(state, remaining)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                state = next_state;
                if !state.queue.is_empty() {
                    break false;
                }
                if wait_result.timed_out() {
                    break true;
                }
            };
            state.idle -= 1;
            if let Some(job) = state.queue.pop_front() {
                drop(state);
                job();
                state = self
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
            } else if timed_out {
                return;
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use std::sync::Arc;

    use tokio::time::{Duration, timeout};
    use wasmtime::{Config, Engine, Store};

    #[test]
    fn native_concurrent_export_does_not_deadlock_single_blocking_thread() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .max_blocking_threads(1)
            .enable_all()
            .build()
            .expect("single-blocking-thread test runtime");

        runtime.block_on(async {
            struct HandleSpawner(tokio::runtime::Handle);
            impl crate::RuntimeSpawner for HandleSpawner {
                fn spawn(&self, task: crate::SpawnFuture) -> Result<(), crate::SpawnError> {
                    drop(self.0.spawn(task));
                    Ok(())
                }

                fn spawn_blocking(
                    &self,
                    task: Box<dyn FnOnce() + Send + 'static>,
                ) -> Result<(), crate::SpawnError> {
                    drop(self.0.spawn_blocking(task));
                    Ok(())
                }
            }

            let mut config = Config::new();
            config.wasm_component_model(true);
            config.wasm_component_model_async(true);
            config.concurrency_support(true);
            let engine = Engine::new(&config).expect("test engine");
            let store = Store::new(&engine, ());
            let spawner = Arc::new(HandleSpawner(tokio::runtime::Handle::current()));
            let executor =
                crate::StoreExecutor::start(store, crate::LegacySyncReentry::new(), spawner)
                    .await
                    .expect("start concurrent store");
            let handle = executor.handle();

            // Simulate a concurrent native export that blocks waiting on a host import which
            // itself requires Tokio's single blocking worker.
            let result = timeout(
                Duration::from_secs(5),
                executor.call_guest(move |mut guest| {
                    Box::pin(async move {
                        guest
                            .call_native_concurrent(move || {
                                handle.run_with_accessor_blocking(|_| {
                                    Box::pin(async {
                                        tokio::task::spawn_blocking(|| 42u32)
                                            .await
                                            .map_err(wasmtime::Error::msg)
                                    })
                                })
                            })
                            .await
                    })
                }),
            )
            .await
            .expect("native export must not deadlock when max_blocking_threads == 1")
            .expect("native export should succeed");
            assert_eq!(result, 42);
            executor
                .shutdown(|_| Box::pin(async { Ok(()) }))
                .await
                .expect("shutdown store");
        });
    }
}
