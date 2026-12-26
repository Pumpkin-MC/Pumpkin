//! Gives freed heap memory back to the system on glibc.
//!
//! glibc's `malloc` only returns memory to the system from the top of each heap. A server frees
//! a lot from the middle of its heaps as chunks, entities and packets come and go, so glibc ends
//! up holding hundreds of megabytes it doesn't use anymore. `malloc_trim` hands those free pages
//! back. It runs on its own thread so the tick never waits for it.

/// Starts the trimming thread. Does nothing outside glibc.
pub fn spawn() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        use std::{thread, time::Duration, time::Instant};

        /// Time between two trims.
        const TRIM_INTERVAL: Duration = Duration::from_secs(10);

        let spawned = thread::Builder::new()
            .name("Memory-Trim".to_string())
            .spawn(|| {
                loop {
                    thread::sleep(TRIM_INTERVAL);
                    let start = Instant::now();
                    // SAFETY: `malloc_trim` takes no pointer and is thread-safe: it locks each
                    // arena while it releases that arena's free pages.
                    let released = unsafe { libc::malloc_trim(0) };
                    tracing::debug!(
                        "malloc_trim released memory: {} in {:?}",
                        released != 0,
                        start.elapsed()
                    );
                }
            });
        if let Err(error) = spawned {
            tracing::debug!("Could not start the memory trimming thread: {error}");
        }
    }
}
