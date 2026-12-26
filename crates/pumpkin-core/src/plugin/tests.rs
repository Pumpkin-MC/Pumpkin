use super::unload::Registrations;
use super::*;
use crate::command::node::registration::RegistrationError;
use crate::plugin::api::PluginFuture;
use crate::test_support::TestServer;

type Hook = Box<dyn Fn(Arc<Context>) -> PluginFuture<'static, Result<(), String>> + Send + Sync>;

fn hook<F>(f: impl Fn(Arc<Context>) -> F + Send + Sync + 'static) -> Hook
where
    F: Future<Output = Result<(), String>> + Send + 'static,
{
    Box::new(move |context| Box::pin(f(context)))
}

struct Hooks {
    on_load: Hook,
    on_unload: Hook,
}

/// One instance per load: a loader holding it would look like a running call.
struct TestPlugin {
    hooks: Arc<Hooks>,
    panic_on_drop: bool,
}

impl Drop for TestPlugin {
    fn drop(&mut self) {
        assert!(!self.panic_on_drop, "test instance destructor");
    }
}

impl Plugin for TestPlugin {
    fn on_load(&self, context: Arc<Context>) -> PluginFuture<'_, Result<(), String>> {
        (self.hooks.on_load)(context)
    }

    fn on_unload(&self, context: Arc<Context>) -> PluginFuture<'_, Result<(), String>> {
        (self.hooks.on_unload)(context)
    }
}

/// Loads `<name>.test` files from memory, counting released libraries.
#[derive(Default)]
struct TestLoader {
    plugins: SyncMutex<HashMap<PathBuf, Arc<Hooks>>>,
    dependencies: SyncMutex<HashMap<PathBuf, Vec<String>>>,
    unloaded: AtomicU64,
    /// Without `can_unload`
    resident: bool,
    managed: bool,
    panic_on_drop: bool,
}

impl TestLoader {
    fn add(&self, name: &str, on_load: Hook, on_unload: Hook) -> PathBuf {
        let path = PathBuf::from(format!("{name}.test"));
        self.plugins
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(path.clone(), Arc::new(Hooks { on_load, on_unload }));
        path
    }

    fn depend(&self, path: &Path, on: &str) {
        self.dependencies
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(path.to_path_buf(), vec![on.to_string()]);
    }

    fn unloaded(&self) -> u64 {
        self.unloaded.load(std::sync::atomic::Ordering::SeqCst)
    }
}

impl PluginLoader for TestLoader {
    fn load<'a>(&'a self, path: &'a Path) -> loader::PluginLoadFuture<'a> {
        Box::pin(async move {
            let hooks = self
                .plugins
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get(path)
                .cloned()
                .ok_or(LoaderError::InvalidLoaderData)?;
            let plugin: Arc<dyn Plugin> = Arc::new(TestPlugin {
                hooks,
                panic_on_drop: self.panic_on_drop,
            });
            let name = path.file_stem().unwrap_or_default().to_string_lossy();
            let metadata = PluginMetadata {
                name: name.into_owned(),
                version: "1".to_string(),
                authors: Vec::new(),
                description: String::new(),
                dependencies: self
                    .dependencies
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .get(path)
                    .cloned()
                    .unwrap_or_default(),
                permissions: Vec::new(),
            };
            Ok((plugin, metadata, Box::new(()) as Box<dyn Any + Send + Sync>))
        })
    }

    fn can_load(&self, path: &Path) -> bool {
        self.plugins
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains_key(path)
    }

    fn unload(&self, _data: Box<dyn Any + Send + Sync>) -> loader::PluginUnloadFuture<'_> {
        // Counted when it runs, not when it is created
        Box::pin(async {
            self.unloaded
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        })
    }

    fn can_unload(&self) -> bool {
        !self.resident
    }

    fn callbacks_own_code(&self) -> bool {
        self.managed
    }
}

struct TestService;

impl Payload for TestService {
    fn get_name_static() -> &'static str {
        "test_service"
    }

    fn get_name(&self) -> &'static str {
        "test_service"
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

#[test]
fn service_under_two_names_is_drained_once() {
    let payload: Arc<dyn Payload> = Arc::new(TestService);
    let mut services = Services::default();
    for name in ["one", "two"] {
        let service = Service {
            owner: "p".to_string(),
            payload: Arc::clone(&payload),
        };
        services.insert(name.to_string(), service);
    }
    drop(payload);

    let registrations = Registrations {
        handlers: Vec::new(),
        services: services.take_owned("p"),
        loaders: Vec::new(),
    };
    assert!(!registrations.in_use());
}

#[test]
fn registering_a_service_again_retires_nothing() {
    let payload: Arc<dyn Payload> = Arc::new(TestService);
    let mut services = Services::default();
    for _ in 0..2 {
        let service = Service {
            owner: "p".to_string(),
            payload: Arc::clone(&payload),
        };
        services.insert("one".to_string(), service);
    }
    assert!(services.replaced.is_empty());
}

/// Waits on initializations that name a plugin of manager `id`.
fn init_waits_of(id: u64) -> usize {
    INIT_WAITS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .filter(|((waiter, _), (awaited, _))| *waiter == id || *awaited == id)
        .count()
}

fn ok() -> Hook {
    hook(|_| async { Ok(()) })
}

#[tokio::test]
async fn permission_decisions_use_the_loaded_artifact() {
    let plugins = tempfile::tempdir().unwrap();
    let test_loader = TestLoader::default();
    let path = test_loader.add("in-memory", ok(), ok());
    let loader: Arc<dyn PluginLoader> = Arc::new(test_loader);
    let (instance, mut metadata, data) = loader.load(&path).await.unwrap();
    metadata
        .permissions
        .push(permissions::FS_READ_DATA.to_owned());
    let manager = PluginManager::default();
    let config = PluginsConfig {
        ask_permission_confirmation: false,
        ..Default::default()
    };

    // A loader without a snapshot can still load, but cannot create reusable approvals.
    let library = PendingLibrary::new(&loader, data);
    let (grants, _) = manager
        .check_permissions_cached(&library, &metadata, plugins.path(), &config)
        .await;
    assert_eq!(grants.as_ref(), Some(&metadata.permissions));
    let data = library.claim().unwrap();
    assert_eq!(plugins.path().read_dir().unwrap().count(), 0);

    // Neither old format establishes which binary the operator made a decision about.
    let digest = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    let refusal = cache::PermissionCacheEntry {
        denied: metadata.permissions.clone(),
        ..Default::default()
    };
    let legacy = serde_json::json!({"entries": {digest: &refusal}});
    std::fs::write(
        plugins.path().join("permission_cache.json"),
        legacy.to_string(),
    )
    .unwrap();
    refusal
        .save(
            &plugins
                .path()
                .join("permission_cache")
                .join(format!("{digest}.json")),
        )
        .await
        .unwrap();
    let library = PendingLibrary::new(&loader, Box::new(HashedPluginData::new(b"abc", data)));
    let (grants, _) = manager
        .check_permissions_cached(&library, &metadata, plugins.path(), &config)
        .await;
    assert_eq!(grants.as_ref(), Some(&metadata.permissions));
    let entry_path = plugins
        .path()
        .join(PERMISSION_CACHE_DIR)
        .join(format!("{digest}.json"));
    let mut cached = cache::PermissionCacheEntry::load(&entry_path)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(cached.granted, metadata.permissions);
    cached.load = false;
    cached.save(&entry_path).await.unwrap();
    let (grants, _) = manager
        .check_permissions_cached(&library, &metadata, plugins.path(), &config)
        .await;
    assert!(grants.is_none());
    library.discard(instance).await;
}

impl PluginManager {
    pub(crate) fn release_test_plugins(&self) {
        // Test plugins may block in unload or deliberately stay resident.
        self.plugins
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }
}

fn test_server(loader: Arc<TestLoader>) -> TestServer {
    let world = tempfile::tempdir().unwrap();
    let basic = pumpkin_config::BasicConfiguration {
        default_level_name: world.path().to_string_lossy().into_owned(),
        allow_nether: false,
        allow_end: false,
        ..Default::default()
    };
    let vanilla_data = crate::data::VanillaData {
        banned_ip_list: SyncRwLock::default(),
        banned_player_list: SyncRwLock::default(),
        operator_config: SyncRwLock::default(),
        user_cache: SyncRwLock::default(),
        whitelist_config: SyncRwLock::default(),
    };
    let mut advanced = pumpkin_config::AdvancedConfiguration::default();
    // Plugin lifecycle tests do not need to fetch Bedrock authentication keys.
    advanced.networking.bedrock.online_mode = false;
    TestServer::for_plugins(
        world,
        Server::new(
            basic,
            advanced,
            pumpkin_config::TelemetryConfig::default(),
            vanilla_data,
            vec![loader],
        ),
    )
    .expect("a fresh world sets up")
}

#[test]
fn blocking_handlers_run_by_priority_then_registration_before_notifications() {
    use crate::plugin::server::ServerBroadcastEvent;
    use pumpkin_util::text::TextComponent;

    struct Append(&'static str);
    impl EventRwHandler<ServerBroadcastEvent> for Append {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut ServerBroadcastEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                event.message = event.message.clone().add_child(TextComponent::text(self.0));
            })
        }
    }

    #[derive(Default)]
    struct Observer(std::sync::OnceLock<String>);
    impl EventRoHandler<ServerBroadcastEvent> for Observer {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a ServerBroadcastEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                assert!(self.0.set(event.message.clone().get_text()).is_ok());
            })
        }
    }

    let server = test_server(Arc::new(TestLoader::default()));
    let manager = &server.plugin_manager;
    let observer = Arc::new(Observer::default());
    manager.register_nonblocking(Arc::clone(&observer), EventPriority::Lowest, None);
    for (priority, name) in [
        (EventPriority::High, "E"),
        (EventPriority::Normal, "C"),
        (EventPriority::Highest, "F"),
        (EventPriority::Lowest, "A"),
        (EventPriority::Normal, "D"),
        (EventPriority::Low, "B"),
    ] {
        manager.register_blocking(Arc::new(Append(name)), priority, Some(name.into()));
    }
    let event = ServerBroadcastEvent::new(TextComponent::empty(), TextComponent::empty());
    let result = server.runtime.block_on(manager.fire(&server, event));
    assert_eq!(result.message.get_text(), "ABCDEF");
    assert_eq!(observer.0.get().map(String::as_str), Some("ABCDEF"));
}

/// Waits for `condition`, failing the test after the drain timeout and a margin.
async fn eventually(condition: impl Fn() -> bool) {
    let waited = tokio::time::timeout(HANDLER_DRAIN_TIMEOUT * 2, async {
        while !condition() {
            tokio::time::sleep(HANDLER_DRAIN_POLL).await;
        }
    })
    .await;
    assert!(waited.is_ok(), "condition never held");
}

#[test]
fn cancelled_unload_still_releases_the_plugin() {
    let loader = Arc::new(TestLoader::default());
    let started = Arc::new(Notify::new());
    let finish = Arc::new(Notify::new());
    let (on_started, on_finish) = (Arc::clone(&started), Arc::clone(&finish));
    let path = loader.add(
        "a",
        ok(),
        hook(move |_| {
            let (started, finish) = (Arc::clone(&on_started), Arc::clone(&on_finish));
            async move {
                started.notify_one();
                finish.notified().await;
                Ok(())
            }
        }),
    );
    let server = test_server(Arc::clone(&loader));
    server.runtime.block_on(async {
        let manager = &server.plugin_manager;
        assert!(manager.try_load_plugin(&server, &path).await.is_ok());

        // The caller gives up while on_unload runs
        tokio::select! {
            _ = manager.unload_plugin("a") => panic!("on_unload is still blocked"),
            () = started.notified() => {}
        }
        finish.notify_one();

        eventually(|| !manager.is_plugin_loaded("a")).await;
        assert_eq!(loader.unloaded(), 1);
    });
}

#[test]
fn failed_owner_does_not_wait_on_a_child_waiting_for_it() {
    let loader = Arc::new(TestLoader::default());
    let child_loader = Arc::new(TestLoader::default());
    let waiting = Arc::new(Notify::new());
    let child_waiting = Arc::clone(&waiting);
    let child = child_loader.add(
        "c",
        hook(move |context| {
            let waiting = Arc::clone(&child_waiting);
            async move {
                waiting.notify_one();
                context
                    .plugin_manager
                    .wait_for_plugin("p")
                    .await
                    .map_err(|e| e.to_string())
            }
        }),
        ok(),
    );
    let owner_loader = SyncMutex::new(Some(Arc::clone(&child_loader)));
    let owner = loader.add(
        "p",
        hook(move |context| {
            let child_loader = owner_loader
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
            let (waiting, child) = (Arc::clone(&waiting), child.clone());
            async move {
                let Some(child_loader) = child_loader else {
                    return Err("loaded twice".to_string());
                };
                context.register_plugin_loader(child_loader).await;
                // Its own task: the child's wait on this on_load is not seen as a cycle
                let server = Arc::clone(&context.server);
                tokio::spawn(async move {
                    server.plugin_manager.try_load_plugin(&server, &child).await
                });
                waiting.notified().await;
                Err("owner fails".to_string())
            }
        }),
        ok(),
    );
    let server = test_server(Arc::clone(&loader));
    server.runtime.block_on(async {
        drop(child_loader);

        let loaded = tokio::time::timeout(
            HANDLER_DRAIN_TIMEOUT * 2,
            server.plugin_manager.try_load_plugin(&server, &owner),
        )
        .await;
        assert!(matches!(loaded, Ok(Err(_))), "owner cleanup hung");
        assert!(!server.plugin_manager.is_plugin_loaded("c"));
        assert_eq!(loader.unloaded(), 1);
    });
}

#[test]
fn retried_files_load_after_their_dependencies() {
    let server = test_server(Arc::new(TestLoader::default()));
    server.runtime.block_on(async {
        let manager = &server.plugin_manager;

        // A chain, so the set's order is almost never the dependency order
        let late = Arc::new(TestLoader::default());
        for i in 0..6 {
            let path = late.add(&format!("p{i}"), ok(), ok());
            if i > 0 {
                late.depend(&path, &format!("p{}", i - 1));
            }
            manager.unloaded_files.write().await.insert(path);
        }

        let retry = manager.add_loader(&server, late).await;
        assert!(matches!(retry, LoaderRetry::Loaded(6)));
    });
}

#[test]
fn plugin_missing_a_dependency_loads_once_a_loader_brings_it() {
    let loader = Arc::new(TestLoader::default());
    let dependent = loader.add("c", ok(), ok());
    loader.depend(&dependent, "d");
    let server = test_server(Arc::clone(&loader));
    server.runtime.block_on(async {
        let manager = &server.plugin_manager;
        assert!(manager.try_load_plugin(&server, &dependent).await.is_err());

        let late = Arc::new(TestLoader::default());
        let dependency = late.add("d", ok(), ok());
        manager.unloaded_files.write().await.insert(dependency);
        let retry = manager.add_loader(&server, late).await;
        assert!(matches!(retry, LoaderRetry::Loaded(2)));
        assert!(manager.is_plugin_active("c"));
    });
}

#[test]
fn owner_of_a_resident_plugin_stays_in_reload_all() {
    let loader = Arc::new(TestLoader::default());
    let child_loader = Arc::new(TestLoader {
        resident: true,
        ..TestLoader::default()
    });
    let child = child_loader.add("c", ok(), ok());
    let owner_loader = SyncMutex::new(Some(child_loader));
    let owner = loader.add(
        "p",
        hook(move |context| {
            let child_loader = owner_loader
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
            async move {
                if let Some(child_loader) = child_loader {
                    context.register_plugin_loader(child_loader).await;
                }
                Ok(())
            }
        }),
        ok(),
    );
    let other = loader.add("q", ok(), ok());
    let server = test_server(Arc::clone(&loader));
    server.runtime.block_on(async {
        let manager = &server.plugin_manager;
        for path in [&owner, &other, &child] {
            assert!(manager.try_load_plugin(&server, path).await.is_ok());
        }

        let resident = manager.resident_plugins();
        assert_eq!(resident, HashSet::from(["p".to_string(), "c".to_string()]));
    });
}

#[test]
fn owner_turned_resident_after_the_snapshot_is_kept() {
    let loader = Arc::new(TestLoader::default());
    let child_loader = Arc::new(TestLoader {
        resident: true,
        ..TestLoader::default()
    });
    let child = child_loader.add("c", ok(), ok());
    let owner_loader = SyncMutex::new(Some(child_loader));
    let owner = loader.add(
        "p",
        hook(move |context| {
            let child_loader = owner_loader
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
            async move {
                if let Some(child_loader) = child_loader {
                    context.register_plugin_loader(child_loader).await;
                }
                Ok(())
            }
        }),
        ok(),
    );
    let server = test_server(Arc::clone(&loader));
    server.runtime.block_on(async {
        let manager = &server.plugin_manager;
        assert!(manager.try_load_plugin(&server, &owner).await.is_ok());
        assert!(manager.resident_plugins().is_empty());

        // The child starts after the snapshot, before the owner is claimed
        assert!(manager.try_load_plugin(&server, &child).await.is_ok());
        assert!(manager.unload("p", None, true).await.is_ok());
        assert!(manager.is_plugin_active("p"));
        assert!(manager.is_plugin_active("c"));
    });
}

#[test]
fn child_of_an_unloading_owner_goes_to_another_loader() {
    let loader = Arc::new(TestLoader::default());
    let child_loader = Arc::new(TestLoader::default());
    let child = child_loader.add("c", ok(), ok());
    let owner_loader = SyncMutex::new(Some(Arc::clone(&child_loader)));
    let owner = loader.add(
        "p",
        hook(move |context| {
            let child_loader = owner_loader
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
            async move {
                if let Some(child_loader) = child_loader {
                    context.register_plugin_loader(child_loader).await;
                }
                Ok(())
            }
        }),
        ok(),
    );
    let server = test_server(Arc::clone(&loader));
    server.runtime.block_on(async {
        let manager = &server.plugin_manager;
        assert!(manager.try_load_plugin(&server, &owner).await.is_ok());

        // Where unload stands right after it closes the owner, before the children snapshot
        let context = manager
            .active_plugin_context("p")
            .expect("p was just loaded");
        drop(context.close());
        // Another loader for the file, the refused child goes to it
        let other = Arc::new(TestLoader::default());
        other.add("c", ok(), ok());
        manager.add_loader(&server, other).await;

        // A load that picked the loader before the close: loads skip it after
        let (instance, metadata, loader_data) = child_loader.load(&child).await.unwrap();
        let picked: Arc<dyn PluginLoader> = Arc::clone(&child_loader) as _;
        let reserved = manager
            .spawn_plugin_initialization(
                Arc::clone(&server),
                PendingLibrary::new(&picked, loader_data),
                instance,
                metadata,
                child.clone(),
            )
            .await;
        // The caller gets the load through the other loader
        let (_, task) = reserved.expect("loaded again through the other loader");
        assert!(matches!(task.await, Ok(Ok(()))));
        assert_eq!(child_loader.unloaded(), 1);
        assert!(manager.is_plugin_loaded("c"));
        assert!(!manager.unloaded_files.read().await.contains(&child));
    });
}

#[test]
fn sealed_context_refuses_commands_and_permissions() {
    let loader = Arc::new(TestLoader::default());
    let path = loader.add("a", ok(), ok());
    let server = test_server(Arc::clone(&loader));
    server.runtime.block_on(async {
        let manager = &server.plugin_manager;
        assert!(manager.try_load_plugin(&server, &path).await.is_ok());
        let context = manager
            .active_plugin_context("a")
            .expect("a was just loaded");

        context.seal();
        assert_eq!(
            context.register_command(
                crate::command::argument_builder::command("late", ""),
                "late"
            ),
            Err(RegistrationError::Closed)
        );
        assert!(!context.commands.has_published());
        let permission = pumpkin_util::permission::Permission::new(
            "a:late",
            "",
            pumpkin_util::permission::PermissionDefault::Allow,
        );
        assert!(context.register_permission(permission).is_err());
        assert!(!server.permission_manager.registry.has_permission("a:late"));
    });
}

#[test]
fn unload_keeps_the_library_while_a_rejected_command_is_dropping() {
    use crate::command::{
        CommandSource,
        argument_builder::{ArgumentBuilder, command},
    };
    use std::sync::mpsc;

    struct BlockOnDrop(Arc<Notify>, mpsc::SyncSender<()>);
    impl Drop for BlockOnDrop {
        fn drop(&mut self) {
            self.0.notify_one();
            let _ = self.1.send(());
        }
    }

    let loader = Arc::new(TestLoader::default());
    let path = loader.add("demo", ok(), ok());
    let server = test_server(Arc::clone(&loader));
    server.runtime.block_on(async {
        let manager = &server.plugin_manager;
        manager.try_load_plugin(&server, &path).await.unwrap();
        let context = manager.active_plugin_context("demo").unwrap();

        // A rejected command alone does not pin the library.
        assert_eq!(
            context.register_command(command("help", ""), "run"),
            Err(RegistrationError::Occupied("help".into()))
        );
        assert!(!context.commands.has_published());
        let dropping = Arc::new(Notify::new());
        let (wait, release) = mpsc::sync_channel(0);
        let guard = BlockOnDrop(dropping.clone(), wait);
        // A late caller can still own plugin code after the last sweep.
        context.seal();
        let registration = tokio::task::spawn_blocking(move || {
            let node = command("help", "").requires(move |_: &CommandSource| {
                let _ = &guard;
                true
            });
            assert_eq!(
                context.register_command(node, "run"),
                Err(RegistrationError::Closed)
            );
        });
        tokio::time::timeout(HANDLER_DRAIN_TIMEOUT, dropping.notified())
            .await
            .unwrap();
        let result =
            tokio::time::timeout(HANDLER_DRAIN_TIMEOUT, manager.unload_plugin("demo")).await;
        drop(release);
        registration.await.unwrap();
        assert!(matches!(
            result,
            Ok(Err(ManagerError::LoaderError(LoaderError::LibraryInUse)))
        ));
        assert_eq!(loader.unloaded(), 0);
    });
}

#[test]
fn managed_callbacks_do_not_pin_loader_data() {
    let loader = Arc::new(TestLoader {
        managed: true,
        ..TestLoader::default()
    });
    let path = loader.add(
        "demo",
        hook(|context| async move {
            context
                .register_command(crate::command::argument_builder::command("demo", ""), "run")
                .unwrap();
            Ok(())
        }),
        ok(),
    );
    let server = test_server(loader.clone());
    server.runtime.block_on(async {
        let manager = &server.plugin_manager;
        manager.try_load_plugin(&server, &path).await.unwrap();
        let old = server.command_dispatcher();
        assert!(old.has_command("demo"));
        manager.unload_plugin("demo").await.unwrap();
        assert!(!old.has_command("demo"));
        assert_eq!(loader.unloaded(), 1);
    });
}

#[test]
fn panicking_instance_keeps_the_library_and_releases_the_name() {
    let loader = Arc::new(TestLoader {
        panic_on_drop: true,
        ..TestLoader::default()
    });
    let server = test_server(loader.clone());
    server.runtime.block_on(async {
        let manager = &server.plugin_manager;
        let path = loader.add("demo", ok(), ok());
        manager.try_load_plugin(&server, &path).await.unwrap();
        assert!(
            manager
                .unload_plugin("demo")
                .await
                .is_err_and(|e| e.is_library_in_use())
        );
        assert!(!manager.is_plugin_loaded("demo"));

        let failed = loader.add("demo", hook(|_| async { Err("load failed".into()) }), ok());
        assert!(matches!(
            manager.try_load_plugin(&server, &failed).await,
            Err(ManagerError::LoaderError(
                LoaderError::InitializationFailed(_)
            ))
        ));
        assert!(!manager.is_plugin_loaded("demo"));
        assert_eq!(loader.unloaded(), 0);
    });
}

#[test]
fn command_destructors_run_after_the_hook_without_holding_the_plugin_name() {
    use crate::command::{
        CommandSource,
        argument_builder::{ArgumentBuilder, command},
    };
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    };

    struct Guard {
        hook_done: Arc<AtomicBool>,
        dropped: tokio::sync::mpsc::UnboundedSender<(bool, mpsc::Sender<()>)>,
        panic_on_drop: bool,
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            let (release, wait) = mpsc::channel();
            let _ = self
                .dropped
                .send((self.hook_done.load(Ordering::Acquire), release));
            assert!(!self.panic_on_drop, "test command destructor");
            let _ = wait.recv_timeout(HANDLER_DRAIN_TIMEOUT * 2);
        }
    }

    let loader = Arc::new(TestLoader::default());
    let server = test_server(loader.clone());
    server.runtime.block_on(async {
        let manager = &server.plugin_manager;
        for fail in [false, true] {
            let hook_done = Arc::new(AtomicBool::new(false));
            let done = hook_done.clone();
            let (dropped, mut observed) = tokio::sync::mpsc::unbounded_channel();
            let path = loader.add("demo", hook(move |ctx| {
                let guard = Guard { hook_done: hook_done.clone(), dropped: dropped.clone(), panic_on_drop: fail };
                async move {
                    ctx.register_command(command("example", "").requires(move |_: &CommandSource| {
                        let _ = &guard;
                        true
                    }), "run").unwrap();
                    if fail { Err("failed on purpose".into()) } else { Ok(()) }
                }
            }), hook(move |_| {
                done.store(true, Ordering::Release);
                async { Ok(()) }
            }));
            let result = tokio::time::timeout(HANDLER_DRAIN_TIMEOUT, async {
                manager.try_load_plugin(&server, &path).await?;
                manager.unload_plugin("demo").await
            }).await.unwrap();
            assert!(matches!(result, Err(ManagerError::LoaderError(LoaderError::InitializationFailed(_))) if fail)
                || matches!(result, Err(ManagerError::LoaderError(LoaderError::CommandsResident)) if !fail));
            let (after_hook, release) = tokio::time::timeout(HANDLER_DRAIN_TIMEOUT, observed.recv()).await.unwrap().unwrap();
            assert!(after_hook);
            assert!(!manager.is_plugin_loaded("demo"));
            assert!(!server.command_dispatcher.load().has_command("example"));
            drop(release);
        }
        let fresh = loader.add("demo", ok(), ok());
        manager.try_load_plugin(&server, &fresh).await.unwrap();
        manager.unload_plugin("demo").await.unwrap();
        assert_eq!(loader.unloaded(), 1);
    });
}

#[test]
fn replacement_commands_are_isolated_from_retired_contexts() {
    use crate::command::{
        CommandContext, CommandSender,
        argument_builder::{ArgumentBuilder, command, literal},
    };
    struct Value(i32);
    impl crate::command::node::CommandExecutor for Value {
        fn execute(&self, _: &CommandContext) -> pumpkin_command::node::CommandExecutorResult {
            Ok(self.0)
        }
    }

    let loader = Arc::new(TestLoader::default());
    let late_result = Arc::new(std::sync::OnceLock::new());
    let observation = late_result.clone();
    let path = loader.add(
        "demo",
        hook(|ctx| async move {
            ctx.register_command_with_aliases(
                command("example", "").then(literal("old").executes(Value(41))),
                &["short".into()],
                "run",
            )
            .unwrap();
            ctx.register_command(command("example", "").executes(Value(40)), "run")
                .unwrap();
            Ok(())
        }),
        hook(move |ctx| {
            let _ = observation.set(ctx.register_command(command("late", ""), "late"));
            async { Ok(()) }
        }),
    );
    let server = test_server(Arc::clone(&loader));
    server.runtime.block_on(async {
        let manager = &server.plugin_manager;
        let source = CommandSender::Console.into_source(&server);
        let initial = server.command_dispatcher.load().tree.len();
        assert!(manager.try_load_plugin(&server, &path).await.is_ok());
        let old = server.command_dispatcher.load_full();
        let pending = old.parse_input("short old", &source);
        assert_eq!(old.execute_input("short", &source), Ok(40));
        assert_eq!(old.execute_input("short old", &source), Ok(41));
        let retired = manager.active_plugin_context("demo").unwrap();
        assert!(matches!(
            manager.unload_plugin("demo").await,
            Err(ManagerError::LoaderError(LoaderError::CommandsResident))
        ));
        assert_eq!(
            manager.plugin_entry("demo").await.unwrap().status,
            PluginStatus::Unloaded
        );
        assert_eq!(server.command_dispatcher.load().tree.len(), initial);
        assert_eq!(late_result.get(), Some(&Err(RegistrationError::Closed)));
        assert!(old.execute(pending).is_err());

        let replacement = loader.add(
            "demo",
            hook(|ctx| async move {
                ctx.register_command(command("example", "").executes(Value(42)), "run")
                    .unwrap();
                Ok(())
            }),
            ok(),
        );
        assert!(manager.try_load_plugin(&server, &replacement).await.is_ok());
        assert!(!retired.unregister_command("example"));
        let current = server.command_dispatcher.load_full();
        assert_eq!(current.execute_input("example", &source), Ok(42));
        assert!(current.execute_input("example old", &source).is_err());
        assert!(!current.has_command("short"));
        assert!(!current.has_command("late"));
        assert_eq!(current.tree.len(), initial + 1);
        assert_eq!(loader.unloaded(), 0);
    });
}

#[test]
fn failed_initialization_retires_commands_before_on_unload() {
    use crate::command::argument_builder::command;
    use pumpkin_util::permission::{Permission, PermissionDefault};

    let loader = Arc::new(TestLoader::default());
    let observed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let on_unload = Arc::clone(&observed);
    let path = loader.add(
        "demo",
        hook(|ctx| async move {
            ctx.register_command_with_aliases(command("partial", ""), &["short".into()], "run")
                .unwrap();
            Err("failed after registration".into())
        }),
        hook(move |ctx| {
            let observed = Arc::clone(&on_unload);
            async move {
                assert_eq!(
                    ctx.register_command(command("late", ""), "run"),
                    Err(RegistrationError::Closed)
                );
                ctx.register_permission(Permission::new(
                    "demo:late",
                    "",
                    PermissionDefault::Allow,
                ))?;
                let commands = ctx.server.command_dispatcher.load();
                observed.store(
                    !commands.has_command("partial")
                        && !commands.has_command("short")
                        && !commands.has_command("late"),
                    std::sync::atomic::Ordering::Release,
                );
                Ok(())
            }
        }),
    );
    let server = test_server(Arc::clone(&loader));
    server.runtime.block_on(async {
        let manager = &server.plugin_manager;
        let initial = server.command_dispatcher.load().tree.len();
        assert!(matches!(
            manager.try_load_plugin(&server, &path).await,
            Err(ManagerError::LoaderError(
                LoaderError::InitializationFailed(_)
            ))
        ));
        assert!(observed.load(std::sync::atomic::Ordering::Acquire));
        assert_eq!(server.command_dispatcher.load().tree.len(), initial);
        assert!(
            !server
                .permission_manager
                .registry
                .has_permission("demo:late")
        );
        assert!(matches!(
            manager.plugin_entry("demo").await.unwrap().status,
            PluginStatus::Failed(_)
        ));
        assert_eq!(loader.unloaded(), 0);
    });
}

#[test]
fn concurrent_extensions_survive_publication_and_unregister_together() {
    use crate::command::{
        CommandSender,
        argument_builder::{ArgumentBuilder, command, literal},
    };

    let loader = Arc::new(TestLoader::default());
    let path = loader.add("demo", ok(), ok());
    let server = test_server(Arc::clone(&loader));
    server.runtime.block_on(async {
        let manager = &server.plugin_manager;
        manager.try_load_plugin(&server, &path).await.unwrap();
        let context = manager.active_plugin_context("demo").unwrap();
        let baseline = server.command_dispatcher.load().tree.len();
        let start = std::sync::Barrier::new(4);
        let names = ["north", "south", "east", "west"];
        std::thread::scope(|threads| {
            for name in names {
                let (context, start) = (&context, &start);
                threads.spawn(move || {
                    start.wait();
                    context
                        .register_command_with_aliases(
                            command("directions", "").then(literal(name)),
                            &["dir".into()],
                            "run",
                        )
                        .unwrap();
                });
            }
        });
        let current = server.command_dispatcher.load_full();
        let source = CommandSender::Console.into_source(&server);
        let suggestions = current.suggest("dir ", &source);
        for name in names {
            assert!(suggestions.iter().any(|s| s.suggestion == name));
        }
        assert!(context.unregister_command("dir"));
        assert!(current.suggest("directions ", &source).is_empty());
        assert_eq!(server.command_dispatcher.load().tree.len(), baseline);
    });
}

#[test]
fn permission_only_reload_refreshes_bedrock_commands() -> Result<(), Box<dyn std::error::Error>> {
    use crate::{
        command::argument_builder::{ArgumentBuilder, command},
        entity::player::Player,
        net::{
            ClientPlatform, GameProfile, PlayerConfig,
            bedrock::nethernet::{test_client, test_packets},
        },
    };
    use pumpkin_protocol::{
        bedrock::client::available_commands::CAvailableCommands, codec::var_uint::VarUInt,
        packet::Packet, serial::PacketRead,
    };
    use pumpkin_util::{
        GameMode,
        permission::{Permission, PermissionDefault},
    };

    let loader = Arc::new(TestLoader::default());
    let path = loader.add(
        "demo",
        hook(|ctx| async move {
            ctx.register_permission(Permission::new("demo:use", "", PermissionDefault::Allow))
        }),
        ok(),
    );
    let server = test_server(loader);
    server.runtime.block_on(async {
        let manager = &server.plugin_manager;
        manager.try_load_plugin(&server, &path).await?;
        server.register_test_command(command("shared", "").requires("demo:use"));
        let client = test_client(&server).await?;
        let world = server.worlds.load().first().cloned().ok_or("No world")?;
        let player = Arc::new(Player::new(
            Arc::new(ClientPlatform::Bedrock(client.clone())),
            GameProfile {
                id: uuid::Uuid::new_v4(),
                name: "CmdTest".into(),
                properties: ArcSwap::default(),
                profile_actions: None,
            },
            PlayerConfig::default(),
            &world,
            GameMode::Survival,
        ));
        assert!(server.admit_player(&world, &player));
        server.flush_command_lists();
        manager.unload_plugin("demo").await?;
        server.flush_command_lists();
        manager.try_load_plugin(&server, &path).await?;
        server.flush_command_lists();
        server.flush_command_lists();

        let packets = test_packets(&client).await;
        let visible: Vec<_> = packets
            .iter()
            .filter_map(|packet| {
                let mut payload = packet.as_ref();
                let id = VarUInt::read(&mut payload).ok()?.0 as i32;
                (id == CAvailableCommands::PACKET_ID)
                    .then(|| payload.windows(6).any(|name| name == b"shared"))
            })
            .collect();
        assert_eq!(visible, [true, false, true]);
        Ok(())
    })
}

/// `p`, which registers `child_loader` as its loader on its first load.
fn owner_of(loader: &TestLoader, child_loader: &Arc<TestLoader>) -> PathBuf {
    let child_loader = SyncMutex::new(Some(Arc::clone(child_loader)));
    loader.add(
        "p",
        hook(move |context| {
            let child_loader = child_loader
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
            async move {
                if let Some(child_loader) = child_loader {
                    context.register_plugin_loader(child_loader).await;
                }
                Ok(())
            }
        }),
        ok(),
    )
}

#[test]
fn hot_reloaded_owner_brings_its_children_back() {
    let loader = Arc::new(TestLoader::default());
    // One child loader per load of the owner
    let mut child = PathBuf::new();
    let mut child_loaders = Vec::new();
    for _ in 0..2 {
        let child_loader = Arc::new(TestLoader::default());
        child = child_loader.add("c", ok(), ok());
        child_loaders.push(child_loader);
    }
    let owner = loader.add(
        "p",
        registers_one_of(Arc::new(SyncMutex::new(child_loaders))),
        ok(),
    );
    let server = test_server(Arc::clone(&loader));
    server.runtime.block_on(async {
        let manager = &server.plugin_manager;
        assert!(manager.try_load_plugin(&server, &owner).await.is_ok());
        assert!(manager.try_load_plugin(&server, &child).await.is_ok());

        manager.hot_reload(&server, &owner).await;
        eventually(|| manager.is_plugin_active("p")).await;
        assert!(manager.is_plugin_active("c"));
    });
}

/// A loader hook handing out one of `loaders` per load.
fn registers_one_of(loaders: Arc<SyncMutex<Vec<Arc<TestLoader>>>>) -> Hook {
    hook(move |context| {
        let loader = loaders.lock().unwrap_or_else(PoisonError::into_inner).pop();
        async move {
            if let Some(loader) = loader {
                context.register_plugin_loader(loader).await;
            }
            Ok(())
        }
    })
}

#[test]
fn hot_reloaded_owner_brings_back_a_child_depending_on_a_later_one() {
    let loader = Arc::new(TestLoader::default());
    // p loads q and d, q loads c, d depends on c. Fresh loaders per load of their owner
    let outer: Arc<SyncMutex<Vec<Arc<TestLoader>>>> = Arc::default();
    let inner: Arc<SyncMutex<Vec<Arc<TestLoader>>>> = Arc::default();
    let (mut q, mut d, mut c) = (PathBuf::new(), PathBuf::new(), PathBuf::new());
    for _ in 0..2 {
        let p_loader = Arc::new(TestLoader::default());
        q = p_loader.add("q", registers_one_of(Arc::clone(&inner)), ok());
        d = p_loader.add("d", ok(), ok());
        p_loader.depend(&d, "c");
        let q_loader = Arc::new(TestLoader::default());
        c = q_loader.add("c", ok(), ok());
        outer
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(p_loader);
        inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(q_loader);
    }
    let owner = loader.add("p", registers_one_of(outer), ok());
    let server = test_server(Arc::clone(&loader));
    server.runtime.block_on(async {
        let manager = &server.plugin_manager;
        for path in [&owner, &q, &c, &d] {
            assert!(manager.try_load_plugin(&server, path).await.is_ok());
        }

        manager.hot_reload(&server, &owner).await;
        for name in ["p", "q", "c", "d"] {
            assert!(manager.is_plugin_active(name), "{name} is not back");
        }
    });
}

#[test]
fn owner_unload_waits_for_a_failed_child_cleanup() {
    let loader = Arc::new(TestLoader::default());
    let child_loader = Arc::new(TestLoader::default());
    let (started, finish) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    let (on_started, on_finish) = (Arc::clone(&started), Arc::clone(&finish));
    let child = child_loader.add(
        "c",
        hook(|context| async move {
            // An older snapshot can still hold callbacks supplied by the parent loader.
            context
                .register_command(
                    crate::command::argument_builder::command("late", ""),
                    "late",
                )
                .unwrap();
            Err("child fails".to_string())
        }),
        hook(move |_| {
            let (started, finish) = (Arc::clone(&on_started), Arc::clone(&on_finish));
            async move {
                started.notify_one();
                finish.notified().await;
                Ok(())
            }
        }),
    );
    let owner = owner_of(&loader, &child_loader);
    let server = test_server(Arc::clone(&loader));
    server.runtime.block_on(async {
        // A loader held from outside counts as in use
        drop(child_loader);
        assert!(
            server
                .plugin_manager
                .try_load_plugin(&server, &owner)
                .await
                .is_ok()
        );

        let loading = Arc::clone(&server);
        let load = tokio::spawn(async move {
            loading
                .plugin_manager
                .try_load_plugin(&loading, &child)
                .await
        });
        started.notified().await;

        // The child's commands pin p, so p's library must stay
        let unloading = Arc::clone(&server);
        let unload = tokio::spawn(async move { unloading.plugin_manager.unload_plugin("p").await });
        // Lets p's unload reach the child before its cleanup goes on
        tokio::time::sleep(Duration::from_millis(200)).await;
        let waited_for_child = !unload.is_finished();
        finish.notify_one();
        let unload = unload.await;
        load.await
            .expect("child load task panicked")
            .expect_err("child load must fail");
        assert!(waited_for_child, "p's unload did not wait for the child");
        assert!(
            matches!(&unload, Ok(Err(e)) if e.is_library_in_use()),
            "{unload:?}"
        );
        assert_eq!(loader.unloaded(), 0);

        // A new load with the same name did not supply the retained loader.
        let manager = &server.plugin_manager;
        manager.try_load_plugin(&server, &owner).await.unwrap();
        manager.unload_plugin("p").await.unwrap();
        assert_eq!(loader.unloaded(), 1);
    });
}

#[test]
fn child_waiting_on_the_unloading_caller_is_unloaded_later() {
    let loader = Arc::new(TestLoader::default());
    let child_loader = Arc::new(TestLoader::default());
    let child = child_loader.add(
        "c",
        hook(|context| async move {
            context
                .plugin_manager
                .wait_for_initialization("x")
                .await
                .map_err(|e| e.to_string())
        }),
        ok(),
    );
    let owner = owner_of(&loader, &child_loader);
    let unloaded = Arc::new(SyncMutex::new(None));
    let result = Arc::clone(&unloaded);
    let caller = loader.add(
        "x",
        hook(move |context| {
            let (result, child) = (Arc::clone(&result), child.clone());
            async move {
                let manager = Arc::clone(&context.plugin_manager);
                let server = Arc::clone(&context.server);
                // Its own task: the child's wait on this on_load is not seen as a cycle
                tokio::spawn(async move {
                    server.plugin_manager.try_load_plugin(&server, &child).await
                });
                eventually(|| init_waits_of(manager.id) > 0).await;
                // The child's unload waits on this on_load, so it is a cycle here
                let started = std::time::Instant::now();
                let unload = manager.unload_plugin("p").await;
                *result.lock().unwrap_or_else(PoisonError::into_inner) =
                    Some((unload, started.elapsed()));
                Ok(())
            }
        }),
        ok(),
    );
    let server = test_server(Arc::clone(&loader));
    server.runtime.block_on(async {
        let manager = &server.plugin_manager;
        assert!(manager.try_load_plugin(&server, &owner).await.is_ok());
        assert!(manager.try_load_plugin(&server, &caller).await.is_ok());

        let (unload, took) = unloaded
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
            .expect("x unloaded p");
        // Kept for the deferred child right away, not after the drain timed out
        assert!(took < HANDLER_DRAIN_TIMEOUT, "took {took:?}");
        assert!(unload.is_err_and(|e| e.is_library_in_use()));
        assert_eq!(
            loader.unloaded(),
            0,
            "p released under an initializing child"
        );
        eventually(|| !manager.is_plugin_loaded("c")).await;
        eventually(|| child_loader.unloaded() == 1).await;
    });
}

#[test]
fn retried_child_waiting_on_its_owner_does_not_hang() {
    let loader = Arc::new(TestLoader::default());
    let child_loader = Arc::new(TestLoader::default());
    let child = child_loader.add(
        "c",
        hook(|context| async move {
            context
                .plugin_manager
                .wait_for_initialization("p")
                .await
                .map_err(|e| e.to_string())
        }),
        ok(),
    );
    let owner = owner_of(&loader, &child_loader);
    let server = test_server(Arc::clone(&loader));
    server.runtime.block_on(async {
        let manager = &server.plugin_manager;
        // No loader for it yet, so it waits for one
        assert!(manager.try_load_plugin(&server, &child).await.is_err());

        // p's on_load adds the loader, which retries c, and c waits on p
        let loaded = tokio::time::timeout(
            HANDLER_DRAIN_TIMEOUT,
            manager.try_load_plugin(&server, &owner),
        )
        .await;
        assert!(matches!(loaded, Ok(Ok(_))), "{loaded:?}");
        // c's wait on p ends once p is loaded, it is not refused as a cycle
        eventually(|| manager.is_plugin_active("c")).await;
    });
}

#[test]
fn unloading_an_old_load_does_not_wait_on_a_new_one() {
    let loader = Arc::new(TestLoader::default());
    let (release, first) = (Arc::new(Notify::new()), Arc::new(AtomicBool::new(true)));
    let (on_release, on_first) = (Arc::clone(&release), Arc::clone(&first));
    let path = loader.add(
        "a",
        hook(move |_| {
            let (release, first) = (Arc::clone(&on_release), Arc::clone(&on_first));
            async move {
                // The second load stays in on_load until released
                if !first.swap(false, std::sync::atomic::Ordering::SeqCst) {
                    release.notified().await;
                }
                Ok(())
            }
        }),
        ok(),
    );
    let server = test_server(Arc::clone(&loader));
    server.runtime.block_on(async {
        let manager = &server.plugin_manager;
        let old = manager.try_load_plugin(&server, &path).await.unwrap();
        manager.unload_plugin("a").await.unwrap();
        let (_, task) = manager.start_loading_plugin(&server, &path).await.unwrap();

        let unload =
            tokio::time::timeout(Duration::from_secs(1), manager.unload_loaded(&old)).await;
        release.notify_one();
        assert!(
            matches!(unload, Ok(Err(ManagerError::PluginNotFound(_)))),
            "{unload:?}"
        );
        assert!(matches!(task.await, Ok(Ok(()))));
    });
}

#[test]
fn replacement_unloading_its_predecessor_is_not_a_deadlock() {
    let loader = Arc::new(TestLoader::default());
    let old: Arc<SyncMutex<Option<PluginId>>> = Arc::default();
    let result = Arc::new(SyncMutex::new(None));
    let (on_old, on_result) = (Arc::clone(&old), Arc::clone(&result));
    let path = loader.add(
        "a",
        hook(move |context| {
            let old = on_old
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            let result = Arc::clone(&on_result);
            async move {
                // The second load unloads the first, which is gone already
                if let Some(old) = old {
                    let unload = context.plugin_manager.unload_loaded(&old).await;
                    *result.lock().unwrap_or_else(PoisonError::into_inner) = Some(unload);
                }
                Ok(())
            }
        }),
        ok(),
    );
    let server = test_server(Arc::clone(&loader));
    server.runtime.block_on(async {
        let manager = &server.plugin_manager;
        let first = manager.try_load_plugin(&server, &path).await.unwrap();
        manager.unload_plugin("a").await.unwrap();
        *old.lock().unwrap_or_else(PoisonError::into_inner) = Some(first);
        assert!(manager.try_load_plugin(&server, &path).await.is_ok());

        let unload = result.lock().unwrap_or_else(PoisonError::into_inner).take();
        assert!(
            matches!(unload, Some(Err(ManagerError::PluginNotFound(_)))),
            "{unload:?}"
        );
    });
}

#[test]
fn retried_child_depending_on_its_owner_loads() {
    let loader = Arc::new(TestLoader::default());
    let child_loader = Arc::new(TestLoader::default());
    let child = child_loader.add("c", ok(), ok());
    child_loader.depend(&child, "p");
    let retry = Arc::new(SyncMutex::new(None));
    let (on_retry, owner_loader) = (Arc::clone(&retry), Arc::clone(&child_loader));
    let owner = loader.add(
        "p",
        hook(move |context| {
            let (retry, child_loader) = (Arc::clone(&on_retry), Arc::clone(&owner_loader));
            async move {
                let added = context.register_plugin_loader(child_loader).await;
                *retry.lock().unwrap_or_else(PoisonError::into_inner) = Some(added);
                Ok(())
            }
        }),
        ok(),
    );
    let server = test_server(Arc::clone(&loader));
    server.runtime.block_on(async {
        let manager = &server.plugin_manager;
        // No loader for it yet, so it waits for one
        assert!(manager.try_load_plugin(&server, &child).await.is_err());

        assert!(manager.try_load_plugin(&server, &owner).await.is_ok());
        assert_eq!(
            retry.lock().unwrap_or_else(PoisonError::into_inner).take(),
            Some(LoaderRetry::Pending)
        );
        // c's dependency on p is met once p is loaded
        eventually(|| manager.is_plugin_active("c")).await;
    });
}

#[test]
fn loader_is_registered_once() {
    let loader = Arc::new(TestLoader::default());
    let server = test_server(Arc::clone(&loader));
    server.runtime.block_on(async {
        let manager = &server.plugin_manager;
        let other = Arc::new(TestLoader::default());
        other.add("c", ok(), ok());
        let added = manager.add_loader(&server, Arc::clone(&other) as _).await;
        assert_eq!(added, LoaderRetry::Loaded(0));
        let again = manager.add_loader(&server, other).await;
        assert_eq!(again, LoaderRetry::Refused);
    });
}

#[test]
fn failed_child_of_a_resident_loader_keeps_its_owner() {
    let loader = Arc::new(TestLoader::default());
    let child_loader = Arc::new(TestLoader {
        resident: true,
        ..TestLoader::default()
    });
    let child = child_loader.add(
        "c",
        hook(|_| async { Err("child fails".to_string()) }),
        ok(),
    );
    let owner = owner_of(&loader, &child_loader);
    let server = test_server(Arc::clone(&loader));
    server.runtime.block_on(async {
        // A loader held from outside counts as in use
        drop(child_loader);
        let manager = &server.plugin_manager;
        assert!(manager.try_load_plugin(&server, &owner).await.is_ok());
        assert!(manager.try_load_plugin(&server, &child).await.is_err());

        // The child's leaked runtime may still run the loader's code, which is p's
        let unload = manager.unload_plugin("p").await;
        assert!(unload.is_err_and(|e| e.is_library_in_use()));
        assert_eq!(loader.unloaded(), 0);
    });
}

#[tokio::test]
async fn same_named_plugin_of_another_manager_is_not_a_deadlock() {
    let manager = Arc::new(PluginManager::new(Vec::new()));
    let other = PluginManager::new(Vec::new());
    manager
        .plugin_states
        .write()
        .await
        .insert("a".to_string(), PluginState::Loading);

    // other's "a" loading does not make waiting on this manager's "a" a self-wait
    INITIALIZING_PLUGIN
        .scope((other.id, "a".to_string()), async {
            // Polled on this task, so the wait sees other's scope
            let mut wait = std::pin::pin!(manager.wait_for_all_plugins());
            assert!(futures::poll!(&mut wait).is_pending());
            manager
                .plugin_states
                .write()
                .await
                .insert("a".to_string(), PluginState::Loaded);
            manager.state_notify.notify_waiters();
            assert!(matches!(wait.await, Ok(())));
        })
        .await;
}

#[tokio::test]
async fn on_load_wait_cycles_fail_instead_of_hanging() {
    let manager = Arc::new(PluginManager::new(Vec::new()));
    let mut states = manager.plugin_states.write().await;
    states.insert("a".to_string(), PluginState::Loading);
    states.insert("b".to_string(), PluginState::Loading);
    drop(states);

    // An on_load waiting on itself
    let own = INITIALIZING_PLUGIN
        .scope(
            (manager.id, "a".to_string()),
            manager.wait_for_initialization("a"),
        )
        .await;
    assert!(matches!(own, Err(ManagerError::InitializationDeadlock(_))));

    // b's on_load waits on a, so a's on_load must not wait on b
    let waiting = Arc::clone(&manager);
    let b_waits_on_a = tokio::spawn(
        INITIALIZING_PLUGIN.scope((manager.id, "b".to_string()), async move {
            waiting.wait_for_initialization("a").await
        }),
    );
    eventually(|| init_waits_of(manager.id) > 0).await;
    let mutual = tokio::time::timeout(
        HANDLER_DRAIN_TIMEOUT,
        INITIALIZING_PLUGIN.scope(
            (manager.id, "a".to_string()),
            manager.wait_for_initialization("b"),
        ),
    )
    .await;
    assert!(matches!(
        mutual,
        Ok(Err(ManagerError::InitializationDeadlock(_)))
    ));

    // Once a finishes, b's wait ends and leaves no edge behind
    manager
        .plugin_states
        .write()
        .await
        .insert("a".to_string(), PluginState::Loaded);
    manager.state_notify.notify_waiters();
    assert!(matches!(
        tokio::time::timeout(HANDLER_DRAIN_TIMEOUT, b_waits_on_a).await,
        Ok(Ok(Ok(())))
    ));
    assert_eq!(init_waits_of(manager.id), 0);
}

#[tokio::test]
async fn on_load_wait_cycles_across_managers_fail() {
    let first = Arc::new(PluginManager::new(Vec::new()));
    let second = Arc::new(PluginManager::new(Vec::new()));
    for manager in [&first, &second] {
        manager
            .plugin_states
            .write()
            .await
            .insert("p".to_string(), PluginState::Loading);
    }

    // first's p waits on second's p, so second's p must not wait on first's
    let awaited = Arc::clone(&second);
    let waiting = tokio::spawn(
        INITIALIZING_PLUGIN.scope((first.id, "p".to_string()), async move {
            awaited.wait_for_initialization("p").await
        }),
    );
    eventually(|| init_waits_of(second.id) > 0).await;
    let mutual = tokio::time::timeout(
        HANDLER_DRAIN_TIMEOUT,
        INITIALIZING_PLUGIN.scope(
            (second.id, "p".to_string()),
            first.wait_for_initialization("p"),
        ),
    )
    .await;
    assert!(matches!(
        mutual,
        Ok(Err(ManagerError::InitializationDeadlock(_)))
    ));

    second
        .plugin_states
        .write()
        .await
        .insert("p".to_string(), PluginState::Loaded);
    second.state_notify.notify_waiters();
    assert!(matches!(
        tokio::time::timeout(HANDLER_DRAIN_TIMEOUT, waiting).await,
        Ok(Ok(Ok(())))
    ));
}

use crate::plugin::events::server::ServerTickStartEvent;

#[tokio::test]
async fn queued_event_survives_caller_cancellation() {
    let (submitted, queued) = tokio::sync::oneshot::channel();
    let caller = tokio::spawn(async move {
        let slot = Arc::new(RwLock::new(Some(ServerTickStartEvent::new(3))));
        let slot_clone: Arc<RwLock<dyn EventSlot>> = slot.clone();
        let handle = QueuedEvent(QueuedEventInner::ReadWrite(
            slot_clone.try_write_owned().unwrap(),
        ));
        assert!(submitted.send(handle).is_ok());
        std::future::pending::<()>().await;
        drop(slot);
    });

    let mut handle = queued.await.unwrap();
    caller.abort();
    assert!(caller.await.unwrap_err().is_cancelled());
    handle.write::<ServerTickStartEvent>().unwrap().tick = 4;
    assert_eq!(handle.read::<ServerTickStartEvent>().unwrap().tick, 4);
}

#[tokio::test]
async fn queued_event_shares_edits_and_expires_after_dispatch() {
    let slot = Arc::new(RwLock::new(Some(ServerTickStartEvent::new(1))));

    {
        let mut blocking = QueuedEvent(QueuedEventInner::ReadWrite(
            (slot.clone() as Arc<RwLock<dyn EventSlot>>)
                .write_owned()
                .await,
        ));

        blocking.write::<ServerTickStartEvent>().unwrap().tick = 2;
    };

    {
        let mut notification = QueuedEvent(QueuedEventInner::ReadOnly(
            (slot.clone() as Arc<RwLock<dyn EventSlot>>)
                .read_owned()
                .await,
        ));

        assert!(notification.write::<ServerTickStartEvent>().is_none());
        assert_eq!(notification.read::<ServerTickStartEvent>().unwrap().tick, 2);
    };

    {
        let mut guard = slot.write().await;
        let event = guard.payload_mut().unwrap();
        event
            .as_any_mut()
            .downcast_mut::<ServerTickStartEvent>()
            .unwrap()
            .tick = 3;
    };

    {
        let guard = slot.read().await;
        let event = guard.payload().unwrap();
        assert_eq!(
            event
                .as_any()
                .downcast_ref::<ServerTickStartEvent>()
                .unwrap()
                .tick,
            3
        );
    };

    {
        let notification = QueuedEvent(QueuedEventInner::ReadOnly(
            (slot.clone() as Arc<RwLock<dyn EventSlot>>)
                .read_owned()
                .await,
        ));

        assert_eq!(notification.read::<ServerTickStartEvent>().unwrap().tick, 3);
    };

    assert_eq!(slot.write().await.take().unwrap().tick, 3);

    {
        let notification = QueuedEvent(QueuedEventInner::ReadOnly(
            (slot.clone() as Arc<RwLock<dyn EventSlot>>)
                .read_owned()
                .await,
        ));
        assert!(notification.read::<ServerTickStartEvent>().is_none());
    };

    {
        let mut blocking = QueuedEvent(QueuedEventInner::ReadWrite(
            (slot.clone() as Arc<RwLock<dyn EventSlot>>)
                .write_owned()
                .await,
        ));

        assert!(blocking.write::<ServerTickStartEvent>().is_none());
    };
    assert!(slot.read().await.payload().is_none());
}

#[tokio::test]
async fn topological_sort() {
    let plugins = vec![
        ("A".to_string(), vec!["B".to_string()]),
        ("B".to_string(), vec!["C".to_string()]),
        ("C".to_string(), vec![]),
    ];
    let (sorted, skipped) = PluginManager::topological_sort(&plugins);
    assert_eq!(sorted, vec!["C", "B", "A"]);
    assert!(skipped.is_empty());

    let plugins_complex = vec![
        ("A".to_string(), vec!["B".to_string(), "C".to_string()]),
        ("B".to_string(), vec!["D".to_string()]),
        ("C".to_string(), vec!["D".to_string()]),
        ("D".to_string(), vec![]),
    ];
    let (sorted, skipped) = PluginManager::topological_sort(&plugins_complex);
    // Multiple valid sorts possible, but D must be before B and C, and B, C must be before A.
    assert_eq!(sorted[0], "D");
    assert!(sorted[1] == "B" || sorted[1] == "C");
    assert!(sorted[2] == "B" || sorted[2] == "C");
    assert_eq!(sorted[3], "A");
    assert!(skipped.is_empty());

    let plugins_circular = vec![
        ("A".to_string(), vec!["B".to_string()]),
        ("B".to_string(), vec!["A".to_string()]),
    ];
    let (sorted, skipped) = PluginManager::topological_sort(&plugins_circular);
    assert!(sorted.is_empty());
    assert_eq!(
        skipped,
        vec![
            (
                "A".to_string(),
                "Circular dependency detected involving plugin: A".to_string()
            ),
            (
                "B".to_string(),
                "Circular dependency detected involving plugin: B".to_string()
            ),
        ]
    );

    let plugins_missing = vec![("A".to_string(), vec!["B".to_string()])];
    let (sorted, skipped) = PluginManager::topological_sort(&plugins_missing);
    assert!(sorted.is_empty());
    assert_eq!(
        skipped,
        vec![(
            "A".to_string(),
            "Plugin A depends on missing plugin: B".to_string()
        )]
    );
}

/// One plugin that can never load must not stop the rest.
#[tokio::test]
async fn topological_sort_skips_only_the_broken_plugin() {
    let plugins = vec![
        ("Healthy".to_string(), vec![]),
        ("Broken".to_string(), vec!["NotInstalled".to_string()]),
        ("NeedsHealthy".to_string(), vec!["Healthy".to_string()]),
    ];
    let (sorted, skipped) = PluginManager::topological_sort(&plugins);
    assert_eq!(sorted, vec!["Healthy", "NeedsHealthy"]);
    assert_eq!(
        skipped,
        vec![(
            "Broken".to_string(),
            "Plugin Broken depends on missing plugin: NotInstalled".to_string()
        )]
    );
}
