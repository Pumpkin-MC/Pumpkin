//! Chunk IO's blocking work, on two fixed Rayon pools.
//!
//! Tokio's blocking pool starts a thread whenever none counts as idle the
//! moment a task arrives, so bursts of short region reads grew it to hundreds
//! of threads that lingered for its keep-alive. Rayon's pools have a fixed size
//! and their idle threads sleep.
//!
//! Work that waits on the disk (opening, reading, writing region files) runs on
//! the `ChunkIO` pool, sized past the core count since its threads mostly wait.
//! (De)serialization runs on the global pool, one thread per core, so a slow
//! disk never holds up decoding.

use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::OnceLock;

use rayon::ThreadPool;
use tracing::warn;

/// Fewest `ChunkIO` threads by default, for machines with few cores.
const MIN_IO_THREADS: usize = 16;

/// `None` when the pool failed to start; disk work then runs on the global pool.
static IO_POOL: OnceLock<Option<ThreadPool>> = OnceLock::new();

/// A blocking task panicked; the panic hook has reported it.
#[derive(Debug)]
pub struct TaskFailed;

impl fmt::Display for TaskFailed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("chunk IO task panicked")
    }
}

impl std::error::Error for TaskFailed {}

/// Starts the `ChunkIO` pool with `threads` threads, `0` for the default.
///
/// Only the first call counts, and only before any disk work ran.
pub fn init_io_pool(threads: usize) {
    IO_POOL.get_or_init(|| build_io_pool(threads));
}

fn build_io_pool(threads: usize) -> Option<ThreadPool> {
    let threads = if threads == 0 {
        std::thread::available_parallelism()
            .map_or(1, std::num::NonZero::get)
            .max(MIN_IO_THREADS)
    } else {
        threads
    };
    rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .thread_name(|i| format!("ChunkIO-{i}"))
        .build()
        .inspect_err(|err| warn!("Chunk IO pool failed to start, using the global pool: {err}"))
        .ok()
}

/// Runs `task`, which waits on the disk, on the `ChunkIO` pool.
pub async fn run_io<T, F>(task: F) -> Result<T, TaskFailed>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    run_on(IO_POOL.get_or_init(|| build_io_pool(0)).as_ref(), task).await
}

/// Runs `task`, which keeps a core busy, on the global pool.
pub async fn run_cpu<T, F>(task: F) -> Result<T, TaskFailed>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    run_on(None, task).await
}

/// Runs `task` on `pool` (the global one for `None`) and waits for it without
/// blocking the runtime.
async fn run_on<T, F>(pool: Option<&ThreadPool>, task: F) -> Result<T, TaskFailed>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    let (send, recv) = tokio::sync::oneshot::channel();
    // A panic escaping a spawned Rayon job aborts the process.
    let job = move || {
        let _ = send.send(catch_unwind(AssertUnwindSafe(task)));
    };
    match pool {
        Some(pool) => pool.spawn(job),
        None => rayon::spawn(job),
    }
    match recv.await {
        Ok(Ok(value)) => Ok(value),
        _ => Err(TaskFailed),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    #[expect(clippy::panic, reason = "the panic is what the test is about")]
    async fn a_panicking_task_fails_instead_of_aborting() {
        assert_eq!(run_cpu(|| 7).await.ok(), Some(7));
        assert!(run_cpu(|| -> u8 { panic!("boom") }).await.is_err());
        assert!(run_io(|| -> u8 { panic!("boom") }).await.is_err());
    }

    #[tokio::test]
    async fn disk_work_runs_on_the_io_pool() {
        let name = run_io(|| std::thread::current().name().map(str::to_owned)).await;
        assert!(
            name.ok()
                .flatten()
                .is_some_and(|name| name.starts_with("ChunkIO-"))
        );
    }
}
