// A failed fixture must fail its test, including when built as a dev-dependency.
#![allow(clippy::expect_used, clippy::panic)]

use std::any::Any;
use std::cell::RefCell;
use std::marker::PhantomData;
use std::ops::Deref;
use std::panic::{AssertUnwindSafe, resume_unwind};
use std::rc::Rc;
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use crate::{level::Level, world_info::WorldInfoError};
use futures::{FutureExt, StreamExt, future::BoxFuture, stream::FuturesUnordered};
#[cfg(test)]
use pumpkin_config::world::LevelConfig;
#[cfg(test)]
use pumpkin_data::dimension::Dimension;
use tempfile::TempDir;
use tokio::runtime::Builder;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

// A constructor can fail before publishing its worlds. Only levels opened directly
// by the setup future belong here. Spawned tasks do not inherit this scope.
tokio::task_local! {
    static SETUP_LEVELS: RefCell<Vec<Arc<Level>>>;
}

pub(crate) fn track_setup_level(level: &Arc<Level>) {
    let _ = SETUP_LEVELS.try_with(|levels| levels.borrow_mut().push(level.clone()));
}

type Panic = Box<dyn Any + Send>;
const SHUTDOWN_LIMIT: Duration = Duration::from_secs(30);
const GENERATION_GRACE: Duration = Duration::from_secs(10);

/// Keep the owner in the test. Give entities and spawned tasks ordinary Arc clones.
///
/// Except for plugin tests, fixtures use a current-thread runtime and cannot use
/// `block_in_place`, including via `fire_blocking` with registered handlers.
/// Drop waits for shutdown, so tracked server and level tasks must not wait on the test itself.
#[must_use]
pub struct Fixture<T> {
    handle: Option<Arc<T>>,
    stop: Option<oneshot::Sender<()>>,
    worker: FixtureWorker,
    local: PhantomData<Rc<()>>,
}

impl<T> Deref for Fixture<T> {
    type Target = Arc<T>;

    fn deref(&self) -> &Self::Target {
        self.handle.as_ref().expect("live fixture")
    }
}

impl<T> Drop for Fixture<T> {
    fn drop(&mut self) {
        // The worker still owns the resource until it receives the stop signal.
        // Its final destructor must run inside the shutdown budget.
        drop(self.handle.take());
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        self.worker.wait(None);
    }
}

enum Notice {
    Panic(Panic),
    GenerationTimeout,
    Finished,
}

fn report(events: &mpsc::Sender<Notice>, result: thread::Result<()>) {
    if let Err(payload) = result
        && events.send(Notice::Panic(payload)).is_err()
    {
        tracing::error!("Fixture panicked after the owner stopped waiting");
    }
}

struct FixtureWorker {
    notices: mpsc::Receiver<Notice>,
}

impl FixtureWorker {
    // The private runtime may be stalled, so use the owner's wall clock.
    fn wait(&self, setup_error: Option<&WorldInfoError>) {
        let start = Instant::now();
        let mut failure = None;
        let problem = loop {
            let remaining = SHUTDOWN_LIMIT.saturating_sub(start.elapsed());
            match self.notices.recv_timeout(remaining) {
                Ok(Notice::Panic(payload)) => {
                    failure.get_or_insert(payload);
                }
                Ok(Notice::GenerationTimeout) => {
                    break Some(format!(
                        "chunk generation did not stop within {GENERATION_GRACE:?}"
                    ));
                }
                Ok(Notice::Finished) => break None,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    break Some("fixture worker exited unexpectedly".to_owned());
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    let mut reason = format!("fixture shutdown exceeded {SHUTDOWN_LIMIT:?}");
                    if let Some(error) = setup_error {
                        use std::fmt::Write;
                        write!(reason, " after setup failed: {error}").expect("write to string");
                    }
                    break Some(reason);
                }
            }
        };
        if let Some(message) = &problem {
            tracing::error!("{message}");
        }
        if let Some(error) = setup_error {
            if failure.is_some() {
                tracing::error!("Cleanup panicked after fixture setup failed: {error}");
            }
            return;
        }
        if !thread::panicking() {
            if let Some(payload) = failure {
                resume_unwind(payload);
            }
            if let Some(message) = problem {
                panic!("{message}");
            }
        }
    }
}

impl<T: Send + Sync + 'static> Fixture<T> {
    pub fn open(
        mut runtime: Builder,
        directory: Arc<TempDir>,
        create: impl AsyncFnOnce(&TempDir) -> Result<Arc<T>, WorldInfoError> + Send + 'static,
        close: impl AsyncFnOnce(&Arc<T>, &Cleanup<'_>) -> Vec<Arc<Level>> + Send + 'static,
    ) -> Result<Self, WorldInfoError> {
        let (publish, handle) = mpsc::sync_channel(1);
        let (events, notices) = mpsc::channel();
        let (stop, stopped) = oneshot::channel();
        // Level captures the runtime at construction. Its I/O must keep running even
        // while Drop waits on the only thread of a current-thread Tokio test.
        thread::Builder::new()
            .name("TestFixture".into())
            .spawn(move || {
                let run = || {
                    let root = directory;
                    let runtime = runtime.enable_all().build().expect("test runtime");
                    let result = runtime.block_on(
                        AssertUnwindSafe(async {
                            let ready = publish;
                            let (created, partial) = SETUP_LEVELS
                                .scope(RefCell::default(), async {
                                    let result = AssertUnwindSafe(async { create(&root).await })
                                        .catch_unwind()
                                        .await;
                                    (result, SETUP_LEVELS.with(RefCell::take))
                                })
                                .await;
                            let mut shutdown = Shutdown::default();
                            let (resource, levels) = match created {
                                Ok(Ok(resource)) => {
                                    drop(partial);
                                    let _ = ready.send(Ok(resource.clone()));
                                    let _ = stopped.await;
                                    let levels =
                                        close(&resource, &Cleanup(&events, &shutdown)).await;
                                    (Some(resource), levels)
                                }
                                Ok(Err(error)) => {
                                    let _ = ready.send(Err(error));
                                    (None, partial)
                                }
                                Err(payload) => {
                                    report(&events, Err(payload));
                                    drop(ready);
                                    (None, partial)
                                }
                            };
                            close_levels(levels, &events, &shutdown).await;
                            let expired =
                                tokio::time::timeout(GENERATION_GRACE, shutdown.drain(&events))
                                    .await
                                    .is_err();
                            // A panicking resource destructor must not discard pending generation.
                            report(
                                &events,
                                std::panic::catch_unwind(AssertUnwindSafe(|| drop(resource))),
                            );
                            expired.then_some(shutdown)
                        })
                        .catch_unwind(),
                    );
                    match result {
                        Err(payload) => report(&events, Err(payload)),
                        Ok(Some(mut pending)) => {
                            let handle = runtime.handle().clone();
                            drop(runtime);
                            let _ = events.send(Notice::GenerationTimeout);
                            // These worker signals need neither Tokio I/O nor timers.
                            // Keep this directory alive independently of other fixtures.
                            handle.block_on(pending.drain(&events));
                        }
                        Ok(None) => {}
                    }
                };
                report(&events, std::panic::catch_unwind(AssertUnwindSafe(run)));
                let _ = events.send(Notice::Finished);
            })
            .expect("start fixture worker");
        let worker = FixtureWorker { notices };
        match handle.recv() {
            Ok(Ok(handle)) => Ok(Self {
                handle: Some(handle),
                stop: Some(stop),
                worker,
                local: PhantomData,
            }),
            Ok(Err(error)) => {
                worker.wait(Some(&error));
                Err(error)
            }
            Err(_) => {
                worker.wait(None);
                panic!("fixture exited before setup");
            }
        }
    }
}

#[derive(Default)]
struct Shutdown {
    pending: FuturesUnordered<BoxFuture<'static, thread::Result<()>>>,
}

impl Shutdown {
    async fn drain(&mut self, events: &mpsc::Sender<Notice>) {
        while let Some(result) = self.pending.next().await {
            report(events, result);
        }
    }
}

// Request shutdown in every dimension before waiting for generation.
async fn close_levels(levels: Vec<Arc<Level>>, events: &mpsc::Sender<Notice>, shutdown: &Shutdown) {
    let mut stops = FuturesUnordered::new();
    for level in &levels {
        stops.push(AssertUnwindSafe(level.shutdown()).catch_unwind());
        let level = level.clone();
        shutdown.pending.push(
            AssertUnwindSafe(async move {
                level.wait_for_generation_shutdown().await;
                level.world_portal.store(Arc::new(None));
            })
            .catch_unwind()
            .boxed(),
        );
    }
    // A task tracked by one level may await cancellation of another.
    while let Some(result) = stops.next().await {
        report(events, result);
    }
}

/// Storage can close while a generator callback still uses the fixture directory.
/// Keep only the completion signal so unload can release the world and level.
#[derive(Default)]
pub struct UnloadedLevels(Mutex<Vec<CancellationToken>>);

impl UnloadedLevels {
    pub fn track(&self, level: &Level) {
        if !level.generation_stopped.is_cancelled() {
            self.0
                .lock()
                .expect("unloaded levels")
                .push(level.generation_stopped.clone());
        }
    }
}

pub struct Cleanup<'a>(&'a mpsc::Sender<Notice>, &'a Shutdown);

impl Cleanup<'_> {
    pub fn include_unloaded(&self, levels: &UnloadedLevels) {
        for stopped in levels.0.lock().expect("unloaded levels").drain(..) {
            self.1.pending.push(
                AssertUnwindSafe(stopped.cancelled_owned())
                    .catch_unwind()
                    .boxed(),
            );
        }
    }

    /// Report a panic to the test without skipping subsequent shutdown steps.
    pub fn run(&self, step: impl FnOnce()) {
        report(self.0, std::panic::catch_unwind(AssertUnwindSafe(step)));
    }
}

#[cfg(test)]
pub(crate) type TestLevel = Fixture<Level>;

#[cfg(test)]
impl TestLevel {
    pub(crate) fn overworld(seed: i64) -> Self {
        Self::in_dimension(
            Arc::new(tempfile::tempdir().expect("test directory")),
            seed,
            Dimension::OVERWORLD,
        )
    }

    pub(crate) fn in_dimension(directory: Arc<TempDir>, seed: i64, dimension: Dimension) -> Self {
        Self::configured(directory, seed, dimension, LevelConfig::default())
    }

    pub(crate) fn regional(enabled: bool) -> Self {
        Self::configured(
            Arc::new(tempfile::tempdir().expect("test directory")),
            0,
            Dimension::OVERWORLD,
            LevelConfig {
                region_tick_scheduler: enabled,
                ..LevelConfig::default()
            },
        )
    }

    fn configured(
        directory: Arc<TempDir>,
        seed: i64,
        dimension: Dimension,
        config: LevelConfig,
    ) -> Self {
        Self::open(
            Builder::new_current_thread(),
            directory,
            async move |root| {
                Ok(Level::from_root_folder(
                    &config,
                    root.path().to_path_buf(),
                    seed,
                    dimension,
                )?)
            },
            async |level, _| vec![level.clone()],
        )
        .expect("test level")
    }
}

#[cfg(test)]
#[tokio::test]
async fn panicking_test_drains_level_tasks_before_removing_the_shared_directory() {
    let directory = Arc::new(tempfile::tempdir().unwrap());
    let root = directory.path().to_owned();
    let first = TestLevel::in_dimension(directory.clone(), 0, Dimension::OVERWORLD);
    let last = TestLevel::in_dimension(directory, 0, Dimension::THE_NETHER);
    drop(first);
    assert!(root.is_dir());

    let cancelled = last.cancel_token.clone();
    let path = root.clone();
    let task = last
        .spawn_task(async move {
            cancelled.cancelled().await;
            path.is_dir()
        })
        .unwrap();
    let result = std::panic::catch_unwind(AssertUnwindSafe(move || {
        let _owner = last;
        panic!("test failure");
    }));
    assert_eq!(
        result.unwrap_err().downcast_ref::<&str>(),
        Some(&"test failure")
    );
    assert!(task.is_finished());
    assert!(task.await.unwrap());
    assert!(!root.exists());
}
