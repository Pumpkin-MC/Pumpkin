use std::any::Any;
use std::collections::HashMap;
use std::marker::PhantomData;
use std::ops::Deref;
use std::panic::{AssertUnwindSafe, resume_unwind};
use std::process::Command;
use std::rc::Rc;
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use futures::{FutureExt, StreamExt, future::BoxFuture, stream::FuturesUnordered};
use pumpkin_data::dimension::Dimension;
use pumpkin_data::loaded_tags::{self, ResolvedTag};
use pumpkin_data::tag::{self, RegistryKey, Tag};
use pumpkin_world::world_info::WorldInfoError;
use tempfile::TempDir;
use tokio::runtime::Builder;
use tokio::sync::oneshot;

use crate::{entity::ai::test_support, server::Server, world::World};

type Panic = Box<dyn Any + Send>;
const SHUTDOWN_LIMIT: Duration = Duration::from_secs(30);
const GENERATION_GRACE: Duration = Duration::from_secs(10);

pub type TestWorld = Fixture<World>;
pub type TestServer = Fixture<Server>;

pub fn worker_count() -> usize {
    thread::available_parallelism().map_or(12, std::num::NonZero::get)
}

/// Set for the process that [`runs_alone`] starts.
const ALONE: &str = "PUMPKIN_TEST_ALONE";

/// Whether no other test runs beside this one: nextest starts a process for each test, and
/// `--test-threads=1` runs them one by one on the main thread.
fn is_alone() -> bool {
    std::env::var_os(ALONE).is_some()
        || std::env::var_os("NEXTEST").is_some()
        || thread::current().name() == Some("main")
}

/// For tests that change what the process shares. If other tests run in this one, it runs the
/// calling test in a new process and returns false: the caller is then done.
#[must_use]
pub fn runs_alone() -> bool {
    if is_alone() {
        return true;
    }
    let thread = thread::current();
    let test = thread.name().expect("the harness names the thread");
    let output = Command::new(std::env::current_exe().expect("test binary"))
        .args([test, "--exact", "--include-ignored", "--nocapture"])
        .env(ALONE, "1")
        .output()
        .expect("start the test alone");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{test} failed alone:\n{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    false
}

/// Loaded tags in which some built-in ones have other members. Drop loads the built-in tags again,
/// also when a test fails.
///
/// The tags are shared by the process, so the test has to start with [`runs_alone`].
#[must_use]
pub struct ChangedTags;

impl ChangedTags {
    /// `changed` are tags of `registry` with the ids that replace their members.
    pub fn load(registry: RegistryKey, changed: &[(&Tag, &[u16])]) -> Self {
        assert!(is_alone(), "start the test with `runs_alone`");
        let tags = tag::get_latest_map(registry)
            .values()
            .map(|tag| {
                let resolved = changed
                    .iter()
                    .find(|(changed, _)| changed.name() == tag.name())
                    .map_or_else(
                        || ResolvedTag {
                            values: tag.values().iter().map(str::to_owned).collect(),
                            ids: tag.built_in_ids().to_vec(),
                        },
                        |(_, ids)| ResolvedTag {
                            values: Vec::new(),
                            ids: ids.to_vec(),
                        },
                    );
                (tag.name().to_owned(), resolved)
            })
            .collect();
        loaded_tags::load(HashMap::from([(registry, tags)]));
        Self
    }
}

impl Drop for ChangedTags {
    fn drop(&mut self) {
        loaded_tags::load(HashMap::new());
    }
}

/// Keep the owner in the test. Give entities and spawned tasks ordinary Arc clones.
/// Except for plugin tests, fixtures use a current-thread runtime and cannot use
/// `block_in_place`, including via `fire_blocking` with registered handlers.
/// Drop waits for shutdown, so tracked level tasks must not wait on the test itself.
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
                        write!(reason, " after setup failed: {error}").unwrap();
                    }
                    break Some(reason);
                }
            }
        };
        if let Some(message) = &problem {
            tracing::error!("{message}");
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
    fn open(
        mut runtime: Builder,
        directory: TempDir,
        create: impl AsyncFnOnce(&TempDir) -> Result<Arc<T>, WorldInfoError> + Send + 'static,
        close: impl AsyncFnOnce(&T, &mpsc::Sender<Notice>) -> Shutdown + Send + 'static,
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
                            let resource = match create(&root).await {
                                Ok(resource) => resource,
                                Err(error) => {
                                    let _ = ready.send(Err(error));
                                    return None;
                                }
                            };
                            let _ = ready.send(Ok(resource.clone()));
                            let _ = stopped.await;
                            let mut shutdown = close(&resource, &events).await;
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

impl TestWorld {
    pub fn new() -> Self {
        Self::in_dimension(Dimension::OVERWORLD)
    }

    pub fn in_dimension(dimension: Dimension) -> Self {
        Self::open(
            Builder::new_current_thread(),
            tempfile::tempdir().expect("test world directory"),
            async move |directory| Ok(test_support::world_in_dimension(directory, dimension)),
            async |world, events| close_worlds(std::iter::once(world), events).await,
        )
        .expect("test world")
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
async fn close_worlds<'a>(
    worlds: impl Iterator<Item = &'a World>,
    events: &mpsc::Sender<Notice>,
) -> Shutdown {
    let shutdown = Shutdown::default();
    let mut stops = FuturesUnordered::new();
    for world in worlds {
        let level = world.level.clone();
        shutdown.pending.push(
            AssertUnwindSafe(async move {
                level.wait_for_generation_shutdown().await;
                level.world_portal.store(Arc::new(None));
            })
            .catch_unwind()
            .boxed(),
        );
        stops.push(AssertUnwindSafe(world.level.shutdown()).catch_unwind());
    }
    // A task tracked by one level may await cancellation of another.
    while let Some(result) = stops.next().await {
        report(events, result);
    }
    shutdown
}

impl TestServer {
    pub fn new() -> Self {
        Self::start(test_support::server).expect("test server")
    }

    pub fn start(
        create: impl AsyncFnOnce(&TempDir) -> Result<Arc<Server>, WorldInfoError> + Send + 'static,
    ) -> Result<Self, WorldInfoError> {
        Self::open(
            Builder::new_current_thread(),
            tempfile::tempdir().expect("test server directory"),
            create,
            Self::close,
        )
    }

    pub fn configured(
        directory: TempDir,
        server: impl Future<Output = Result<Arc<Server>, WorldInfoError>> + Send + 'static,
    ) -> Result<Self, WorldInfoError> {
        Self::open(
            Builder::new_current_thread(),
            directory,
            async move |_| server.await,
            Self::close,
        )
    }

    pub fn for_plugins(
        directory: TempDir,
        server: impl Future<Output = Result<Arc<Server>, WorldInfoError>> + Send + 'static,
    ) -> Result<Self, WorldInfoError> {
        // Hooks can block while another hook starts. A private runtime also cancels
        // outstanding plugin tasks before the temporary directory is removed.
        let mut runtime = Builder::new_multi_thread();
        runtime.worker_threads(worker_count().max(2));
        Self::open(runtime, directory, async move |_| server.await, Self::close)
    }

    async fn close(server: &Server, events: &mpsc::Sender<Notice>) -> Shutdown {
        let worlds = server.worlds.load_full();
        report(
            events,
            std::panic::catch_unwind(AssertUnwindSafe(|| {
                server.plugin_manager.release_test_plugins();
            })),
        );
        report(
            events,
            std::panic::catch_unwind(AssertUnwindSafe(|| server.stop())),
        );
        close_worlds(worlds.iter().map(Arc::as_ref), events).await
    }
}

#[tokio::test]
async fn server_drains_queued_generation_before_removing_the_world() {
    use crossbeam::channel;
    use pumpkin_util::math::vector2::Vector2;
    use pumpkin_world::{
        chunk_system::{ChunkLoading, StagedChunkEnum},
        generation::{
            generator::{CustomChunkGenerator, WorldGenerator},
            proto_chunk::ProtoChunk,
        },
    };
    use std::{
        path::PathBuf,
        sync::atomic::{AtomicUsize, Ordering},
        time::Duration,
    };
    use tokio::sync::oneshot;

    struct GatedGenerator {
        dimension: Dimension,
        directory: PathBuf,
        ready: channel::Sender<()>,
        release: channel::Receiver<()>,
        finished: channel::Sender<bool>,
    }

    impl CustomChunkGenerator for GatedGenerator {
        fn dimension(&self) -> &Dimension {
            &self.dimension
        }

        fn seed(&self) -> u64 {
            0
        }

        fn step_to_surface(&self, chunk: &mut ProtoChunk) {
            chunk.stage = StagedChunkEnum::Surface;
            let entered = AtomicUsize::new(0);
            let directory = self.directory.clone();
            let ready = self.ready.clone();
            let release = self.release.clone();
            let finished = self.finished.clone();
            // The final worker queues one more job while every worker is occupied.
            rayon::spawn_broadcast(move |worker| {
                if entered.fetch_add(1, Ordering::Relaxed) + 1 == worker.num_threads() {
                    let path = directory.clone();
                    let done = finished.clone();
                    rayon::spawn(move || {
                        let _ = done.send(path.exists());
                    });
                    let _ = ready.send(());
                }
                let _ = release.recv();
            });
        }
    }

    let (release, gate) = channel::bounded(0);
    let (ready, queued) = channel::unbounded();
    let (finished, completed) = channel::unbounded();
    let (started, closing) = oneshot::channel();
    let mut teardown = tokio::task::spawn_blocking(move || {
        let owner = TestServer::new();
        let world = owner.get_loaded_world(&Dimension::OVERWORLD).unwrap();
        let level = &world.level;
        let directory = level.level_folder.root_folder.clone();
        level.set_world_gen(Arc::new(WorldGenerator::Custom(Arc::new(GatedGenerator {
            dimension: world.dimension.clone(),
            directory: directory.clone(),
            ready,
            release: gate,
            finished,
        }))));
        let mut loading = level.chunk_loading.lock().unwrap();
        loading.add_ticket(Vector2::new(0, 0), ChunkLoading::MAX_LEVEL - 1);
        loading.send_change();
        drop(loading);
        queued
            .recv_timeout(Duration::from_secs(10))
            .expect("generation job queued");

        started
            .send((directory, level.chunk_system_tasks.clone()))
            .unwrap();
        drop(owner);
    });
    let (directory, io) = tokio::time::timeout(Duration::from_secs(30), closing)
        .await
        .unwrap()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(30), io.wait())
        .await
        .expect("chunk I/O stopped");
    let early = tokio::time::timeout(Duration::from_millis(250), &mut teardown).await;
    drop(release);
    assert!(
        early.is_err(),
        "fixture closed with generation still pending"
    );
    teardown.await.unwrap();
    assert_eq!(completed.try_recv(), Ok(true));
    assert!(!directory.exists());
}
