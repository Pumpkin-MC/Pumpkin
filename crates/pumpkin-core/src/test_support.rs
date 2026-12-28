use crate::{entity::ai::test_support, server::Server, world::World};
use pumpkin_data::dimension::Dimension;
use pumpkin_world::{
    level::Level,
    test_support::{Cleanup, Fixture},
    world_info::WorldInfoError,
};
use std::{ops::Deref, sync::Arc, thread};
use tempfile::TempDir;
use tokio::runtime::Builder;

pub fn worker_count() -> usize {
    thread::available_parallelism().map_or(12, std::num::NonZero::get)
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
        // A failed plugin test can leave a hook waiting for a notification forever.
        let drained =
            tokio::time::timeout(std::time::Duration::from_secs(5), server.await_tasks()).await;
        cleanup.run(|| drained.expect("server tasks did not stop before level shutdown"));
        // A timed-out task can still run while levels shut down. Finish any publication
        // in progress and reject new worlds before taking the snapshot.
        server.close_world_creation();
        server
            .worlds
            .load()
            .iter()
            .map(|world| world.level.clone())
            .collect()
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
