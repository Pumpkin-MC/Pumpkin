use crate::{entity::ai::test_support, server::Server, world::World};
use pumpkin_data::dimension::Dimension;
use pumpkin_data::loaded_tags::{self, ResolvedTag};
use pumpkin_data::tag::{self, RegistryKey, Tag};
use pumpkin_world::{
    level::Level,
    test_support::{Cleanup, Fixture},
    world_info::WorldInfoError,
};
use std::{collections::HashMap, ops::Deref, process::Command, sync::Arc, thread};
use tempfile::TempDir;
use tokio::runtime::Builder;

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

#[must_use]
pub struct TestWorld(Fixture<World>);

impl Deref for TestWorld {
    type Target = Arc<World>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

#[must_use]
pub struct TestServer(Fixture<Server>);

impl Deref for TestServer {
    type Target = Arc<Server>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl TestWorld {
    pub fn new() -> Self {
        Self::in_dimension(Dimension::OVERWORLD)
    }

    // Keep synchronous ticket and chunk changes on the same thread as chunk I/O.
    pub async fn run_on_level<F>(test: impl FnOnce(Arc<World>) -> F)
    where
        F: Future<Output = ()> + Send + 'static,
    {
        let world = Self::new();
        let task = world.level.spawn_task(test(world.clone())).unwrap();
        if let Err(error) = task.await {
            std::panic::resume_unwind(error.into_panic());
        }
    }

    pub fn in_dimension(dimension: Dimension) -> Self {
        Fixture::open(
            Builder::new_current_thread(),
            tempfile::tempdir().expect("test world directory").into(),
            async move |directory| Ok(test_support::world_in_dimension(directory, dimension)),
            async |world, _| vec![world.level.clone()],
        )
        .map(Self)
        .expect("test world")
    }
}

impl TestServer {
    pub fn new() -> Self {
        Self::start(test_support::server).expect("test server")
    }

    pub fn regional() -> Self {
        Self::start(test_support::regional_server).expect("regional test server")
    }

    pub fn create_world(&self, name: String, dimension: Dimension) -> Arc<World> {
        // Keep chunk I/O alive while the test thread waits for fixture cleanup.
        let _runtime = self.runtime.enter();
        self.0.create_world(name, dimension)
    }

    pub fn start(
        create: impl AsyncFnOnce(&TempDir) -> Result<Arc<Server>, WorldInfoError> + Send + 'static,
    ) -> Result<Self, WorldInfoError> {
        Fixture::open(
            Builder::new_current_thread(),
            tempfile::tempdir().expect("test server directory").into(),
            create,
            Self::close,
        )
        .map(Self)
    }

    pub fn configured(
        directory: TempDir,
        server: impl Future<Output = Result<Arc<Server>, WorldInfoError>> + Send + 'static,
    ) -> Result<Self, WorldInfoError> {
        Fixture::open(
            Builder::new_current_thread(),
            directory.into(),
            async move |_| server.await,
            Self::close,
        )
        .map(Self)
    }

    pub fn for_plugins(
        directory: TempDir,
        server: impl Future<Output = Result<Arc<Server>, WorldInfoError>> + Send + 'static,
    ) -> Result<Self, WorldInfoError> {
        // Hooks can block while another hook starts. A private runtime also cancels
        // outstanding plugin tasks before the temporary directory is removed.
        let mut runtime = Builder::new_multi_thread();
        runtime.worker_threads(worker_count().max(2));
        Fixture::open(
            runtime,
            directory.into(),
            async move |_| server.await,
            Self::close,
        )
        .map(Self)
    }

    async fn close(server: &Arc<Server>, cleanup: &Cleanup<'_>) -> Vec<Arc<Level>> {
        cleanup.run(|| server.plugin_manager.release_test_plugins());
        cleanup.run(|| server.stop());
        // FixtureWorker bounds the owner's wait. Keep the levels and directory alive
        // on this worker until even slow server tasks finish publishing worlds.
        server.await_tasks().await;
        server.close_world_creation();
        // Unload records pending generation before removing the world. Read in
        // reverse order so a concurrent unload cannot escape both collections.
        let worlds = server.worlds.load_full();
        cleanup.include_unloaded(&server.unloaded_levels);
        worlds.iter().map(|world| world.level.clone()).collect()
    }
}

#[tokio::test]
async fn server_drains_tasks_before_closing_levels() {
    let server = TestServer::new();
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let stopped = server.stop_token.clone();
    let creating = server.clone();
    let task = server.spawn_task(async move {
        stopped.cancelled().await;
        // Cross the former drain timeout on the fixture's private runtime.
        tokio::time::pause();
        tokio::time::advance(std::time::Duration::from_secs(6)).await;
        tokio::time::resume();
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        assert!(!world.level.cancel_token.is_cancelled());
        assert!(world.level.level_folder.root_folder.exists());
        let late = creating
            .try_create_world_with_seed("late".into(), Dimension::OVERWORLD, None)
            .unwrap();
        assert_ne!(
            late.level.level_folder.root_folder,
            world.level.level_folder.root_folder
        );
        assert!(late.level.world_portal.load().is_some());
        late
    });
    drop(server);
    let late = task.await.unwrap();
    assert!(late.level.cancel_token.is_cancelled());
    assert!(late.level.world_portal.load().is_none());
}

#[tokio::test]
async fn failed_setup_closes_prepared_levels_before_removing_the_directory() {
    use futures::FutureExt;
    let (send, receive) = tokio::sync::oneshot::channel();
    let result = TestServer::start(async move |folder| {
        let server = test_support::server(folder).await?;
        let level = server
            .get_world_from_dimension(&Dimension::OVERWORLD)
            .level
            .clone();
        assert!(level.world_portal.load().is_some());
        let root = folder.path().to_owned();
        let cancelled = level.cancel_token.clone();
        let task = level
            .spawn_task(async move {
                cancelled.cancelled().await;
                root.is_dir()
            })
            .unwrap();
        assert!(send.send((level, task)).is_ok());

        // A file in place of the second dimension prevents opening its region folder.
        std::fs::write(
            Level::dimension_folder(folder.path(), &Dimension::THE_NETHER),
            b"",
        )
        .unwrap();
        Level::from_root_folder(
            &server.advanced_config.world,
            folder.path().to_owned(),
            0,
            Dimension::THE_NETHER,
        )?;
        Ok(server)
    });
    assert!(matches!(result, Err(WorldInfoError::IoError(_))));
    let (level, task) = receive.await.unwrap();
    assert!(level.cancel_token.is_cancelled());
    assert!(task.await.unwrap());
    assert!(
        level
            .wait_for_generation_shutdown()
            .now_or_never()
            .is_some()
    );
    assert!(level.world_portal.load().is_none());
    assert!(!level.level_folder.root_folder.exists());
}

#[tokio::test]
async fn server_drains_queued_generation_before_removing_the_world() {
    check_generation_drain(false).await;
    check_generation_drain(true).await;
}

async fn check_generation_drain(unload: bool) {
    use crossbeam::channel;
    use pumpkin_util::math::vector2::Vector2;
    use pumpkin_world::{
        chunk_system::{ChunkLoading, StagedChunkEnum},
        generation::{
            generator::{CustomChunkGenerator, WorldGenerator},
            proto_chunk::ProtoChunk,
        },
    };
    use std::{path::PathBuf, time::Duration};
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

        fn requires_guest_callback(&self, stage: StagedChunkEnum) -> bool {
            stage == StagedChunkEnum::Surface
        }

        fn step_to_surface(&self, chunk: &mut ProtoChunk) {
            chunk.stage = StagedChunkEnum::Surface;
            // The shared worker has handed this stage to the world's callback queue.
            let _ = self.ready.send(());
            let _ = self.release.recv();
            let _ = self.finished.send(self.directory.exists());
        }
    }

    let (release, gate) = channel::bounded(0);
    let (ready, queued) = channel::unbounded();
    let (finished, completed) = channel::unbounded();
    let (started, closing) = oneshot::channel();
    let mut teardown = tokio::task::spawn_blocking(move || {
        let mut runtime = Builder::new_multi_thread();
        runtime.worker_threads(2);
        let owner = Fixture::open(
            runtime,
            tempfile::tempdir().unwrap().into(),
            test_support::server,
            TestServer::close,
        )
        .unwrap();
        let owner = TestServer(owner);
        let world = if unload {
            owner.create_world("arena".into(), Dimension::OVERWORLD)
        } else {
            owner.get_loaded_world(&Dimension::OVERWORLD).unwrap()
        };
        let level = &world.level;
        let directory = level.level_folder.root_folder.clone();
        let generator = Arc::new(WorldGenerator::Custom(Arc::new(GatedGenerator {
            dimension: world.dimension.clone(),
            directory: directory.clone(),
            ready,
            release: gate,
            finished,
        })));
        futures::executor::block_on(level.update_world_gen(None, move |_| Ok((generator, ()))))
            .unwrap();
        let mut loading = level.chunk_loading.lock().unwrap();
        loading.add_ticket(Vector2::new(0, 0), ChunkLoading::MAX_LEVEL - 1);
        loading.send_change();
        drop(loading);
        queued
            .recv_timeout(Duration::from_secs(10))
            .expect("generation job queued");

        if unload {
            owner.runtime.block_on(owner.unload_world("arena")).unwrap();
            assert!(owner.get_world_by_name("arena").is_none());
        }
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
