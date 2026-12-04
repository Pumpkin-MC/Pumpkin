//! Chunk IO's blocking work (region files, (de)serialization) runs on Rayon.
//!
//! Tokio's blocking pool starts a thread whenever none counts as idle the
//! moment a task arrives, so bursts of short region reads grew it to hundreds
//! of threads that lingered for its keep-alive. Rayon's pool has a fixed size,
//! its idle threads sleep, and the `par_iter`s inside these jobs run on the same
//! pool instead of blocking a thread outside it.

use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};

/// A blocking task panicked; the panic hook has reported it.
#[derive(Debug)]
pub struct TaskFailed;

impl fmt::Display for TaskFailed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("chunk IO task panicked")
    }
}

impl std::error::Error for TaskFailed {}

/// Runs `task` on Rayon and waits for it without blocking the runtime.
pub async fn run_blocking<T, F>(task: F) -> Result<T, TaskFailed>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    let (send, recv) = tokio::sync::oneshot::channel();
    // A panic escaping `rayon::spawn` aborts the process.
    rayon::spawn(move || {
        let _ = send.send(catch_unwind(AssertUnwindSafe(task)));
    });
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
        assert_eq!(run_blocking(|| 7).await.ok(), Some(7));
        assert!(run_blocking(|| -> u8 { panic!("boom") }).await.is_err());
    }
}
