use std::marker::PhantomData;
use std::ops::Deref;
use std::panic::{AssertUnwindSafe, resume_unwind};
use std::rc::Rc;
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};

use futures::FutureExt;
use pumpkin_data::dimension::Dimension;
use pumpkin_world::world_info::WorldInfoError;
use tempfile::TempDir;
use tokio::runtime::Builder;
use tokio::sync::oneshot;

use crate::{entity::ai::test_support, server::Server, world::World};

pub type TestWorld = Fixture<World>;
pub type TestServer = Fixture<Server>;

pub fn worker_count() -> usize {
    thread::available_parallelism().map_or(12, std::num::NonZero::get)
}

/// Keep the owner in the test. Give entities and spawned tasks ordinary Arc clones.
/// Except for plugin tests, fixtures use a current-thread runtime and cannot use
/// `block_in_place`, including via `fire_blocking` with registered handlers.
/// Drop waits for shutdown, so tracked level tasks must not wait on the test itself.
#[must_use]
pub struct Fixture<T> {
    handle: Arc<T>,
    stop: Option<oneshot::Sender<()>>,
    worker: Option<JoinHandle<()>>,
    local: PhantomData<Rc<()>>,
}

impl<T> Deref for Fixture<T> {
    type Target = Arc<T>;

    fn deref(&self) -> &Self::Target {
        &self.handle
    }
}

impl<T> Drop for Fixture<T> {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(worker) = self.worker.take()
            && let Err(panic) = worker.join()
            && !thread::panicking()
        {
            resume_unwind(panic);
        }
    }
}

impl<T: Send + Sync + 'static> Fixture<T> {
    fn open(
        mut runtime: Builder,
        directory: TempDir,
        create: impl AsyncFnOnce(&TempDir) -> Result<Arc<T>, WorldInfoError> + Send + 'static,
        close: impl AsyncFnOnce(&T) + Send + 'static,
    ) -> Result<Self, WorldInfoError> {
        let (ready, handle) = mpsc::sync_channel(1);
        let (stop, stopped) = oneshot::channel();
        // Level captures the runtime at construction. Its I/O must keep running even
        // while Drop waits on the only thread of a current-thread Tokio test.
        let worker = thread::Builder::new()
            .name("TestFixture".into())
            .spawn(move || {
                let runtime = runtime.enable_all().build().expect("test runtime");
                runtime.block_on(async {
                    match create(&directory).await {
                        Ok(resource) => {
                            let _ = ready.send(Ok(resource.clone()));
                            let _ = stopped.await;
                            close(&resource).await;
                        }
                        Err(error) => {
                            let _ = ready.send(Err(error));
                        }
                    }
                });
            })
            .expect("start fixture worker");
        match handle.recv() {
            Ok(Ok(handle)) => Ok(Self {
                handle,
                stop: Some(stop),
                worker: Some(worker),
                local: PhantomData,
            }),
            Ok(Err(error)) => {
                if let Err(panic) = worker.join() {
                    resume_unwind(panic);
                }
                Err(error)
            }
            Err(_) => resume_unwind(worker.join().expect_err("fixture exited before setup")),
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
            async |world| world.level.shutdown().await,
        )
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

    async fn close(server: &Server) {
        server.plugin_manager.release_test_plugins();
        server.stop();
        let mut failure = None;
        for world in server.worlds.load().iter() {
            let result = AssertUnwindSafe(world.level.shutdown())
                .catch_unwind()
                .await;
            world.level.world_portal.store(Arc::new(None));
            if let Err(panic) = result {
                failure.get_or_insert(panic);
            }
        }
        if let Some(panic) = failure {
            resume_unwind(panic);
        }
    }
}

#[tokio::test]
async fn setup_error_closes_all_server_worlds() {
    fn setup(server: TestServer) -> Result<TestServer, &'static str> {
        server.get_player_by_name("missing").ok_or("no player")?;
        Ok(server)
    }

    let server = TestServer::start(async |directory| {
        let basic = pumpkin_config::BasicConfiguration {
            default_level_name: directory.path().to_string_lossy().into_owned(),
            ..Default::default()
        };
        let mut advanced = pumpkin_config::AdvancedConfiguration::default();
        advanced.networking.bedrock.online_mode = false;
        Server::new(
            basic,
            advanced,
            pumpkin_config::TelemetryConfig::default(),
            crate::data::VanillaData::default(),
            vec![],
        )
        .await
    })
    .expect("test server");
    let retained = Arc::clone(&server);
    let worlds = retained.worlds.load_full();
    assert_eq!(worlds.len(), 3);
    assert!(matches!(setup(server), Err("no player")));
    assert!(retained.stop_token.is_cancelled());
    for world in worlds.iter() {
        assert!(world.level.world_portal.load().is_none());
        assert!(world.level.chunk_system_tasks.is_closed());
        assert!(world.level.chunk_system_tasks.is_empty());
    }
}

#[tokio::test]
async fn panic_closes_world_before_the_test_runtime_exits() {
    let owner = TestWorld::new();
    let world = Arc::clone(&owner);
    let directory = world.level.level_folder.root_folder.clone();
    assert!(directory.exists());
    let cancelled = world.level.cancel_token.clone();
    let path = directory.clone();
    let (done, mut drained) = oneshot::channel();
    let _task = world
        .level
        .spawn_task(async move {
            cancelled.cancelled().await;
            let _ = done.send(path.exists());
        })
        .expect("level runtime");
    let failure = std::panic::catch_unwind(AssertUnwindSafe(move || {
        let _owner = owner;
        std::panic::panic_any(42u32)
    }))
    .expect_err("the test must still panic");
    assert_eq!(failure.downcast_ref::<u32>(), Some(&42));
    assert!(world.level.chunk_system_tasks.is_closed());
    assert!(world.level.chunk_system_tasks.is_empty());
    assert_eq!(drained.try_recv(), Ok(true));
    assert!(!directory.exists());
}

#[tokio::test]
async fn servers_share_compute_workers_but_keep_their_own_keys() {
    let first = TestServer::new();
    let second = TestServer::new();
    let (a, b) = tokio::join!(
        first.encryption_request(&[1; 4], false),
        second.encryption_request(&[2; 4], false),
    );
    assert!(!a.public_key.is_empty());
    assert!(!b.public_key.is_empty());
    assert_ne!(a.public_key, b.public_key);
    assert!(Arc::ptr_eq(&first.compute_pool, &second.compute_pool));
}
