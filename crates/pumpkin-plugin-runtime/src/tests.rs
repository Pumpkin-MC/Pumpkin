use std::{
    ops::Deref,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

use futures::FutureExt;
use tokio::{
    sync::Notify,
    time::{Duration, timeout},
};
use wasm_encoder::{
    CodeSection, ComponentBuilder, ComponentExportKind, ComponentTypeRef, ComponentValType,
    ConstExpr, EntityType, ExportKind, ExportSection, Function, FunctionSection, GlobalSection,
    GlobalType, ImportSection, Instruction, Module, ModuleArg, PrimitiveValType, TypeBounds,
    TypeSection, ValType,
};
use wasmtime::{
    Config, Engine, Store,
    component::{Component, Linker, Resource, ResourceType},
};

use super::{
    BlockedStore, DriverError, DriverState, LegacyStore, LegacySyncReentry, MAX_SYNC_REENTRY_DEPTH,
    ReentryPolicy, RuntimeSpawner, SpawnError, SpawnFuture, StoreBlockedError,
    chain::{ReentryContext, RootAdmission, before_root_release, scope},
};

struct TestHostState;

struct BoundaryResource;

struct BoundaryState {
    resource_drops: Arc<AtomicUsize>,
    store_dropped: Arc<AtomicBool>,
}

impl Drop for BoundaryState {
    fn drop(&mut self) {
        self.store_dropped.store(true, Ordering::Release);
    }
}

struct TestSpawner {
    runtime: tokio::runtime::Handle,
}

impl RuntimeSpawner for TestSpawner {
    fn spawn(&self, task: SpawnFuture) -> Result<(), SpawnError> {
        drop(self.runtime.spawn(task));
        Ok(())
    }

    fn spawn_blocking(&self, task: Box<dyn FnOnce() + Send + 'static>) -> Result<(), SpawnError> {
        drop(self.runtime.spawn_blocking(task));
        Ok(())
    }
}

struct DroppingSpawner;

impl RuntimeSpawner for DroppingSpawner {
    fn spawn(&self, task: SpawnFuture) -> Result<(), SpawnError> {
        drop(task);
        Ok(())
    }

    fn spawn_blocking(&self, task: Box<dyn FnOnce() + Send + 'static>) -> Result<(), SpawnError> {
        drop(task);
        Ok(())
    }
}

struct AbortRecordingSpawner {
    runtime: tokio::runtime::Handle,
    driver_abort: Arc<Mutex<Option<tokio::task::AbortHandle>>>,
}

impl RuntimeSpawner for AbortRecordingSpawner {
    fn spawn(&self, task: SpawnFuture) -> Result<(), SpawnError> {
        let task = self.runtime.spawn(task);
        let abort = task.abort_handle();
        drop(task);
        self.driver_abort
            .lock()
            .expect("driver abort lock")
            .replace(abort);
        Ok(())
    }

    fn spawn_blocking(&self, task: Box<dyn FnOnce() + Send + 'static>) -> Result<(), SpawnError> {
        drop(self.runtime.spawn_blocking(task));
        Ok(())
    }
}

#[derive(Clone)]
struct TestStore(Arc<LegacyStore<TestHostState>>);

impl TestStore {
    async fn new(store: Store<TestHostState>) -> Self {
        Self::with_policy(store, LegacySyncReentry::new()).await
    }

    async fn with_policy(store: Store<TestHostState>, policy: LegacySyncReentry) -> Self {
        let spawner = Arc::new(TestSpawner {
            runtime: tokio::runtime::Handle::current(),
        });
        Self::with_spawner(store, policy, spawner).await
    }

    async fn with_spawner(
        store: Store<TestHostState>,
        policy: LegacySyncReentry,
        spawner: Arc<dyn RuntimeSpawner>,
    ) -> Self {
        let executor = LegacyStore::start(store, policy, spawner)
            .await
            .expect("start test Store driver");
        Self(Arc::new(executor))
    }
}

impl Deref for TestStore {
    type Target = LegacyStore<TestHostState>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

fn test_engine() -> Engine {
    let mut config = Config::new();
    config.wasm_component_model(true);
    config.wasm_component_model_async(true);
    config.concurrency_support(true);
    Engine::new(&config).expect("test engine")
}

fn test_store() -> Store<TestHostState> {
    Store::new(&test_engine(), TestHostState)
}

async fn legacy_store(store: Store<TestHostState>, policy: &LegacySyncReentry) -> TestStore {
    TestStore::with_policy(store, policy.clone()).await
}

#[allow(clippy::too_many_lines)]
async fn root_admission_lifecycle_scenario() {
    let policy = LegacySyncReentry::new();
    let holding_store = legacy_store(test_store(), &policy).await;
    let first_store = legacy_store(test_store(), &policy).await;
    let second_store = legacy_store(test_store(), &policy).await;
    let third_store = legacy_store(test_store(), &policy).await;
    let holding_started = Arc::new(Notify::new());
    let release_holding = Arc::new(Notify::new());
    let holding_completed = Arc::new(Notify::new());
    let third_attempted = Arc::new(Notify::new());
    let third_started = Arc::new(Notify::new());
    let order = Arc::new(Mutex::new(Vec::new()));

    let holding_driver = holding_store.clone();
    let started = Arc::clone(&holding_started);
    let release = Arc::clone(&release_holding);
    let completed = Arc::clone(&holding_completed);
    let holding = tokio::spawn(async move {
        holding_driver
            .call_guest(move |_| {
                Box::pin(async move {
                    started.notify_one();
                    release.notified().await;
                    completed.notify_one();
                    Ok(())
                })
            })
            .await
    });
    holding_started.notified().await;
    holding.abort();
    assert!(
        holding
            .await
            .expect_err("holding root waiter should be cancelled")
            .is_cancelled()
    );

    let first_order = Arc::clone(&order);
    let first = first_store.call_guest(move |_| {
        Box::pin(async move {
            first_order.lock().expect("order lock").push(1);
            Ok(1)
        })
    });
    tokio::pin!(first);
    assert!(
        timeout(Duration::from_millis(10), &mut first)
            .await
            .is_err()
    );

    let second_order = Arc::clone(&order);
    let second = second_store.call_guest(move |_| {
        Box::pin(async move {
            second_order.lock().expect("order lock").push(2);
            Ok(2)
        })
    });
    tokio::pin!(second);
    assert!(
        timeout(Duration::from_millis(10), &mut second)
            .await
            .is_err()
    );

    let runtime = tokio::runtime::Handle::current();
    let third_driver = third_store.clone();
    let attempted = Arc::clone(&third_attempted);
    let entered = Arc::clone(&third_started);
    let third_order = Arc::clone(&order);
    let third = tokio::task::spawn_blocking(move || {
        attempted.notify_one();
        runtime.block_on(third_driver.call_guest(move |_| {
            Box::pin(async move {
                entered.notify_one();
                third_order.lock().expect("order lock").push(3);
                Ok(3)
            })
        }))
    });
    third_attempted.notified().await;
    assert!(
        timeout(Duration::from_millis(100), third_started.notified())
            .await
            .is_err(),
        "a root from another execution domain entered before the accepted job finished"
    );

    release_holding.notify_one();
    holding_completed.notified().await;
    assert_eq!(first.await.expect("first root"), 1);
    assert_eq!(second.await.expect("second root"), 2);
    assert_eq!(
        third
            .await
            .expect("third root task")
            .expect("third root result"),
        3
    );
    assert_eq!(*order.lock().expect("order lock"), [1, 2, 3]);

    holding_store
        .shutdown(|_| Box::pin(async move { Ok(()) }))
        .await
        .expect("shut down holding store");
    first_store
        .shutdown(|_| Box::pin(async move { Ok(()) }))
        .await
        .expect("shut down first store");
    second_store
        .shutdown(|_| Box::pin(async move { Ok(()) }))
        .await
        .expect("shut down second store");
    third_store
        .shutdown(|_| Box::pin(async move { Ok(()) }))
        .await
        .expect("shut down third store");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn legacy_root_admission_is_fifo_and_cancellation_safe_across_domains() {
    timeout(Duration::from_secs(10), root_admission_lifecycle_scenario())
        .await
        .expect("root admission lifecycle scenario timed out");
}

fn host_call_component(async_functions: bool) -> Vec<u8> {
    let mut module = Module::new();
    let mut types = TypeSection::new();
    types.ty().function([], []);
    module.section(&types);

    let mut imports = ImportSection::new();
    imports.import("", "host", EntityType::Function(0));
    module.section(&imports);

    let mut functions = FunctionSection::new();
    functions.function(0);
    module.section(&functions);

    let mut exports = ExportSection::new();
    exports.export("run", ExportKind::Func, 1);
    module.section(&exports);

    let mut body = Function::new([]);
    body.instruction(&Instruction::Call(0));
    body.instruction(&Instruction::End);
    let mut code = CodeSection::new();
    code.function(&body);
    module.section(&code);

    let mut component = ComponentBuilder::default();
    let (function_type, mut function) = component.type_function(Some("run-type"));
    function
        .async_(async_functions)
        .params([] as [(&str, PrimitiveValType); 0])
        .result(None);
    let imported = component.import("host", ComponentTypeRef::Func(function_type));
    let lowered = component.lower_func(Some("host-lowered"), imported, []);
    let module = component.core_module(Some("guest"), &module);
    let host_instance = component
        .core_instantiate_exports(Some("host-instance"), [("host", ExportKind::Func, lowered)]);
    let guest_instance = component.core_instantiate(
        Some("guest-instance"),
        module,
        [("", ModuleArg::Instance(host_instance))],
    );
    let run_core =
        component.core_alias_export(Some("run-core"), guest_instance, "run", ExportKind::Func);
    let run = component.lift_func(Some("run"), run_core, function_type, []);
    component.export("run", ComponentExportKind::Func, run, None);
    component.finish()
}

#[allow(clippy::too_many_lines)]
fn owned_resource_component() -> Vec<u8> {
    let mut module = Module::new();
    let mut types = TypeSection::new();
    types.ty().function([ValType::I32], []);
    types.ty().function([ValType::I32], [ValType::I32]);
    types.ty().function([], []);
    module.section(&types);

    let mut imports = ImportSection::new();
    imports.import("", "resource-drop", EntityType::Function(0));
    module.section(&imports);

    let mut functions = FunctionSection::new();
    functions.function(0);
    functions.function(1);
    functions.function(0);
    functions.function(0);
    functions.function(2);
    module.section(&functions);

    let mut globals = GlobalSection::new();
    globals.global(
        GlobalType {
            val_type: ValType::I32,
            mutable: true,
            shared: false,
        },
        &ConstExpr::i32_const(0),
    );
    module.section(&globals);

    let mut exports = ExportSection::new();
    exports.export("drop", ExportKind::Func, 1);
    exports.export("return", ExportKind::Func, 2);
    exports.export("trap", ExportKind::Func, 3);
    exports.export("retain", ExportKind::Func, 4);
    exports.export("drop-retained", ExportKind::Func, 5);
    module.section(&exports);

    let mut drop_body = Function::new([]);
    drop_body.instruction(&Instruction::LocalGet(0));
    drop_body.instruction(&Instruction::Call(0));
    drop_body.instruction(&Instruction::End);
    let mut return_body = Function::new([]);
    return_body.instruction(&Instruction::LocalGet(0));
    return_body.instruction(&Instruction::End);
    let mut trap_body = Function::new([]);
    trap_body.instruction(&Instruction::Unreachable);
    trap_body.instruction(&Instruction::End);
    let mut retain_body = Function::new([]);
    retain_body.instruction(&Instruction::LocalGet(0));
    retain_body.instruction(&Instruction::GlobalSet(0));
    retain_body.instruction(&Instruction::End);
    let mut drop_retained_body = Function::new([]);
    drop_retained_body.instruction(&Instruction::GlobalGet(0));
    drop_retained_body.instruction(&Instruction::Call(0));
    drop_retained_body.instruction(&Instruction::End);
    let mut code = CodeSection::new();
    code.function(&drop_body);
    code.function(&return_body);
    code.function(&trap_body);
    code.function(&retain_body);
    code.function(&drop_retained_body);
    module.section(&code);

    let mut component = ComponentBuilder::default();
    let resource = component.import("resource", ComponentTypeRef::Type(TypeBounds::SubResource));
    let resource_drop = component.resource_drop(resource);
    let (owned_resource, owned) = component.type_defined(Some("owned-resource"));
    owned.own(resource);

    let (drop_type, mut drop_signature) = component.type_function(Some("drop-type"));
    drop_signature
        .params([("resource", ComponentValType::Type(owned_resource))])
        .result(None);
    let (return_type, mut return_signature) = component.type_function(Some("return-type"));
    return_signature
        .params([("resource", ComponentValType::Type(owned_resource))])
        .result(Some(ComponentValType::Type(owned_resource)));
    let (drop_retained_type, mut drop_retained_signature) =
        component.type_function(Some("drop-retained-type"));
    drop_retained_signature
        .params([] as [(&str, PrimitiveValType); 0])
        .result(None);

    let module = component.core_module(Some("guest"), &module);
    let intrinsics = component.core_instantiate_exports(
        Some("intrinsics"),
        [("resource-drop", ExportKind::Func, resource_drop)],
    );
    let instance = component.core_instantiate(
        Some("guest-instance"),
        module,
        [("", ModuleArg::Instance(intrinsics))],
    );
    let drop_core =
        component.core_alias_export(Some("drop-core"), instance, "drop", ExportKind::Func);
    let return_core =
        component.core_alias_export(Some("return-core"), instance, "return", ExportKind::Func);
    let trap_core =
        component.core_alias_export(Some("trap-core"), instance, "trap", ExportKind::Func);
    let retain_core =
        component.core_alias_export(Some("retain-core"), instance, "retain", ExportKind::Func);
    let drop_retained_core = component.core_alias_export(
        Some("drop-retained-core"),
        instance,
        "drop-retained",
        ExportKind::Func,
    );
    let drop_resource = component.lift_func(Some("drop"), drop_core, drop_type, []);
    let return_resource = component.lift_func(Some("return"), return_core, return_type, []);
    let trap = component.lift_func(Some("trap"), trap_core, drop_type, []);
    let retain = component.lift_func(Some("retain"), retain_core, drop_type, []);
    let drop_retained = component.lift_func(
        Some("drop-retained"),
        drop_retained_core,
        drop_retained_type,
        [],
    );
    component.export("drop", ComponentExportKind::Func, drop_resource, None);
    component.export("return", ComponentExportKind::Func, return_resource, None);
    component.export("trap", ComponentExportKind::Func, trap, None);
    component.export("retain", ComponentExportKind::Func, retain, None);
    component.export(
        "drop-retained",
        ComponentExportKind::Func,
        drop_retained,
        None,
    );
    component.finish()
}

async fn shutdown_waits_for_in_flight_guest_call_and_rejects_new_work() {
    let store = TestStore::new(test_store()).await;
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());

    let call_store = store.clone();
    let call_started = Arc::clone(&started);
    let call_release = Arc::clone(&release);
    let active_call = tokio::spawn(async move {
        call_store
            .call_guest(move |_| {
                Box::pin(async move {
                    call_started.notify_one();
                    call_release.notified().await;
                    Ok(7u8)
                })
            })
            .await
    });
    started.notified().await;

    let shutdown_store = store.clone();
    let shutdown = tokio::spawn(async move {
        shutdown_store
            .shutdown(|_| Box::pin(async move { Ok("unloaded") }))
            .await
    });
    // Shutdown must drain the in-flight guest before running the finalizer.
    for _ in 0..16 {
        tokio::task::yield_now().await;
    }
    assert!(!shutdown.is_finished());

    release.notify_one();
    assert_eq!(
        active_call
            .await
            .expect("active call task")
            .expect("active call result"),
        7
    );
    assert_eq!(
        shutdown
            .await
            .expect("shutdown task")
            .expect("shutdown result"),
        "unloaded"
    );
    assert_eq!(store.state(), DriverState::Stopped);

    let rejected = store
        .call(|_| ())
        .await
        .expect_err("new work should be rejected after shutdown");
    assert!(rejected.to_string().contains("shutting down"));
}

#[tokio::test]
async fn packet_writer_context_reaches_wasm_host_import() -> wasmtime::Result<()> {
    let engine = test_engine();
    let component = Component::new(&engine, host_call_component(true))?;
    let handle = Arc::new(std::sync::OnceLock::new());
    let host_handle = Arc::clone(&handle);
    let mut linker = Linker::<TestHostState>::new(&engine);
    linker.root().func_wrap_concurrent("host", move |_, ()| {
        let host_handle = Arc::clone(&host_handle);
        Box::pin(async move {
            let store: &super::StoreHandle<TestHostState, LegacySyncReentry> =
                host_handle.get().expect("installed host store handle");
            store
                .in_active_context(async {
                    assert_eq!(super::current_packet_writer(), Some(42));
                })
                .await
        })
    })?;
    let mut wasm_store = Store::new(&engine, TestHostState);
    let instance = linker
        .instantiate_async(&mut wasm_store, &component)
        .await?;
    let run = instance.get_typed_func::<(), ()>(&mut wasm_store, "run")?;
    let store = TestStore::new(wasm_store).await;
    assert!(handle.set(store.handle()).is_ok());
    store
        .call_guest_from_packet_writer(Some(42), move |mut context| {
            Box::pin(async move { context.call(run, ()).await })
        })
        .await?;
    store
        .call_guest(|_| {
            Box::pin(async {
                assert_eq!(super::current_packet_writer(), None);
                Ok(())
            })
        })
        .await?;
    store.shutdown(|_| Box::pin(async { Ok(()) })).await
}

async fn shutdown_waits_for_background_component_call() {
    let engine = test_engine();
    let component = Component::new(&engine, host_call_component(true)).expect("test component");
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let finished = Arc::new(AtomicBool::new(false));
    let host_started = Arc::clone(&started);
    let host_release = Arc::clone(&release);
    let host_finished = Arc::clone(&finished);
    let mut linker = Linker::<TestHostState>::new(&engine);
    linker
        .root()
        .func_wrap_concurrent("host", move |_, ()| {
            let started = Arc::clone(&host_started);
            let release = Arc::clone(&host_release);
            let finished = Arc::clone(&host_finished);
            Box::pin(async move {
                started.notify_one();
                release.notified().await;
                finished.store(true, Ordering::Release);
                Ok(())
            })
        })
        .expect("link guest gate");
    let mut wasm_store = Store::new(&engine, TestHostState);
    let instance = linker
        .instantiate_async(&mut wasm_store, &component)
        .await
        .expect("instantiate test component");
    let run = instance
        .get_typed_func::<(), ()>(&mut wasm_store, "run")
        .expect("run export");
    let store = TestStore::new(wasm_store).await;

    // Return from the setup call while the component call is still pending.
    store
        .call_guest(move |scope| {
            let accessor = scope.accessor();
            let task =
                accessor.spawn(async move |accessor| run.call_concurrent(accessor, ()).await);
            Box::pin(async move { task.map(drop) })
        })
        .await
        .expect("spawn background component call");
    started.notified().await;

    // The shutdown drain must keep polling the guest after unload wakes it.
    store
        .shutdown(move |_| {
            release.notify_one();
            Box::pin(async { Ok(()) })
        })
        .await
        .expect("shut down test store");
    assert!(
        finished.load(Ordering::Acquire),
        "shutdown returned before the background component call got past its gate"
    );
}

async fn explicit_discard_drains_accepted_work() {
    let spawner = Arc::new(TestSpawner {
        runtime: tokio::runtime::Handle::current(),
    });
    let executor = LegacyStore::start(test_store(), LegacySyncReentry::new(), spawner)
        .await
        .expect("start test Store driver");
    let handle = executor.handle();
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());

    let call_handle = handle.clone();
    let call_started = Arc::clone(&started);
    let call_release = Arc::clone(&release);
    let accepted = tokio::spawn(async move {
        call_handle
            .call_guest(move |_| {
                Box::pin(async move {
                    call_started.notify_one();
                    call_release.notified().await;
                    Ok(11u8)
                })
            })
            .await
    });
    started.notified().await;

    executor.discard();
    let rejected = handle
        .call(|_| ())
        .await
        .expect_err("discard should close admission");
    assert!(rejected.to_string().contains("shutting down"));

    release.notify_one();
    assert_eq!(
        accepted
            .await
            .expect("accepted call task")
            .expect("accepted call result"),
        11
    );

    let mut join = handle.driver_join();
    join.wait()
        .await
        .expect("explicit discard should stop the driver cleanly");
    assert_eq!(handle.state(), DriverState::Stopped);
}

async fn owner_drop_drains_accepted_work() {
    let spawner = Arc::new(TestSpawner {
        runtime: tokio::runtime::Handle::current(),
    });
    let executor = LegacyStore::start(test_store(), LegacySyncReentry::new(), spawner)
        .await
        .expect("start test Store driver");
    let handle = executor.handle();
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());

    let call_handle = handle.clone();
    let call_started = Arc::clone(&started);
    let call_release = Arc::clone(&release);
    let accepted = tokio::spawn(async move {
        call_handle
            .call_guest(move |_| {
                Box::pin(async move {
                    call_started.notify_one();
                    call_release.notified().await;
                    Ok(11u8)
                })
            })
            .await
    });
    started.notified().await;

    drop(executor);
    let rejected = handle
        .call(|_| ())
        .await
        .expect_err("owner drop should close admission");
    assert!(rejected.to_string().contains("shutting down"));

    release.notify_one();
    assert_eq!(
        accepted
            .await
            .expect("accepted call task")
            .expect("accepted call result"),
        11
    );

    let mut join = handle.driver_join();
    let error = join
        .wait()
        .await
        .expect_err("owner drop should fail the driver explicitly");
    assert!(
        error.to_string().contains("control was dropped"),
        "unexpected driver error: {error}"
    );

    let executor = LegacyStore::start(
        test_store(),
        LegacySyncReentry::new(),
        Arc::new(TestSpawner {
            runtime: tokio::runtime::Handle::current(),
        }),
    )
    .await
    .expect("start test Store driver");
    let mut join = executor.driver_join();
    drop(executor);
    let error = join
        .wait()
        .await
        .expect_err("dropping the sole owner should fail the driver explicitly");
    assert!(
        error.to_string().contains("control was dropped"),
        "unexpected driver error: {error}"
    );
}

fn nested_active_context_call(
    driver: TestStore,
    remaining: usize,
    blocking: bool,
) -> super::StoreFuture<'static, ()> {
    Box::pin(async move {
        let nested_driver = driver.clone();
        driver
            .call_guest(move |_| {
                Box::pin(async move {
                    if remaining == 0 {
                        return Ok(());
                    }
                    let child = nested_driver.clone();
                    if blocking {
                        let runtime = tokio::runtime::Handle::current();
                        nested_driver
                            .spawn_blocking_in_active_context(move || {
                                super::block_on_with_region(
                                    &runtime,
                                    timeout(
                                        Duration::from_secs(5),
                                        nested_active_context_call(child, remaining - 1, blocking),
                                    ),
                                )
                                .expect("nested guest must be able to poll its region")
                            })
                            .await?
                    } else {
                        nested_driver
                            .in_active_context(nested_active_context_call(
                                child,
                                remaining - 1,
                                blocking,
                            ))
                            .await?
                    }
                })
            })
            .await
    })
}

/// A guest whose synchronous `run` import fires a blocking event into `other` and fails
/// if that event waits for a new root admission instead of joining the chain.
async fn sync_import_into(
    policy: &LegacySyncReentry,
    other: &TestStore,
    calls: &Arc<AtomicUsize>,
) -> (TestStore, wasmtime::component::TypedFunc<(), ()>) {
    let engine = test_engine();
    let component = Component::new(&engine, host_call_component(false)).expect("test component");
    let mut linker = Linker::<TestHostState>::new(&engine);
    let other_for_host = other.clone();
    let calls_for_host = Arc::clone(calls);
    linker
        .root()
        .func_wrap("host", move |_store, ()| {
            let other = other_for_host.clone();
            let calls = Arc::clone(&calls_for_host);
            let runtime = tokio::runtime::Handle::current();
            // Bounded so a regression fails instead of hanging the runtime.
            tokio::task::block_in_place(|| {
                runtime.block_on(timeout(
                    Duration::from_secs(1),
                    other.call_guest(move |_| {
                        Box::pin(async move {
                            calls.fetch_add(1, Ordering::SeqCst);
                            Ok(())
                        })
                    }),
                ))
            })
            .map_err(|_| wasmtime::Error::msg("waited for a new root admission"))?
        })
        .expect("link host function");

    let mut store = Store::new(&engine, TestHostState);
    let instance = linker
        .instantiate_async(&mut store, &component)
        .await
        .expect("instantiate test component");
    let run = instance
        .get_typed_func::<(), ()>(&mut store, "run")
        .expect("run export");
    (legacy_store(store, policy).await, run)
}

/// A synchronous host import that fires a blocking event into another
/// plugin must join the active chain, not wait for a new root admission.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sync_host_import_into_another_store_joins_the_chain() {
    let policy = LegacySyncReentry::new();
    let other = legacy_store(test_store(), &policy).await;
    let other_calls = Arc::new(AtomicUsize::new(0));
    let (driver, run) = sync_import_into(&policy, &other, &other_calls).await;

    timeout(
        Duration::from_secs(2),
        driver.call_guest(move |mut context| Box::pin(async move { context.call(run, ()).await })),
    )
    .await
    .expect("sync host import into another store deadlocked")
    .expect("sync host import into another store failed");
    assert_eq!(other_calls.load(Ordering::SeqCst), 1);

    // Outside any guest call the next root still takes the admission normally.
    other
        .call_guest(|_| Box::pin(async move { Ok(()) }))
        .await
        .expect("root call after the chain ended");

    for store in [driver, other] {
        store
            .shutdown(|_| Box::pin(async move { Ok(()) }))
            .await
            .expect("shut down test store");
    }
}

type RunExport = wasmtime::component::TypedFunc<(), ()>;

/// A guest whose synchronous `run` import calls the `run` export in `target`. Errors it gets
/// back go to `errors`, like a failed event handler the host skips.
async fn sync_import_running(
    policy: &LegacySyncReentry,
    target: Arc<OnceLock<(TestStore, RunExport)>>,
    errors: Arc<Mutex<Vec<bool>>>,
) -> (TestStore, RunExport) {
    let engine = test_engine();
    let component = Component::new(&engine, host_call_component(false)).expect("test component");
    let mut linker = Linker::<TestHostState>::new(&engine);
    linker
        .root()
        .func_wrap("host", move |_store, ()| {
            let (target, run) = target.get().expect("target store").clone();
            let runtime = tokio::runtime::Handle::current();
            // Bounded so a regression fails instead of hanging the runtime.
            let _blocked = BlockedStore::current();
            let result = tokio::task::block_in_place(|| {
                runtime.block_on(timeout(
                    Duration::from_secs(1),
                    target.call_guest(move |mut context| {
                        Box::pin(async move { context.call(run, ()).await })
                    }),
                ))
            });
            if let Err(error) = result.unwrap_or_else(|_| Err(wasmtime::Error::msg("timed out"))) {
                errors
                    .lock()
                    .expect("errors lock")
                    .push(error.is::<StoreBlockedError>());
            }
            Ok(())
        })
        .expect("link host function");
    let mut store = Store::new(&engine, TestHostState);
    let instance = linker
        .instantiate_async(&mut store, &component)
        .await
        .expect("instantiate test component");
    let run = instance
        .get_typed_func::<(), ()>(&mut store, "run")
        .expect("run export");
    (legacy_store(store, policy).await, run)
}

/// A blocking import holds its Store's driver, so an event that comes back to that Store,
/// directly or through another plugin, must fail instead of waiting forever.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn blocking_import_back_into_its_own_store_is_refused() {
    for through_another in [false, true] {
        let policy = LegacySyncReentry::new();
        let errors = Arc::new(Mutex::new(Vec::new()));
        let (first_target, second_target) = (Arc::default(), Arc::default());
        let first =
            sync_import_running(&policy, Arc::clone(&first_target), Arc::clone(&errors)).await;
        let second =
            sync_import_running(&policy, Arc::clone(&second_target), Arc::clone(&errors)).await;
        let target = if through_another { &second } else { &first };
        assert!(first_target.set(target.clone()).is_ok());
        assert!(second_target.set(first.clone()).is_ok());

        // Twice, as the refusal must not leave the Store marked as blocked.
        for calls in 1..=2 {
            let (driver, run) = first.clone();
            driver
                .call_guest(move |mut context| Box::pin(async move { context.call(run, ()).await }))
                .await
                .expect("the outer call still finishes");
            assert_eq!(*errors.lock().expect("errors lock"), vec![true; calls]);
        }
    }
}

/// The unload call holds the admission like any root, so its imports join its chain.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sync_host_import_during_shutdown_joins_the_chain() {
    let policy = LegacySyncReentry::new();
    let other = legacy_store(test_store(), &policy).await;
    let other_calls = Arc::new(AtomicUsize::new(0));
    let (driver, run) = sync_import_into(&policy, &other, &other_calls).await;

    timeout(
        Duration::from_secs(2),
        driver.shutdown(move |mut context| Box::pin(async move { context.call(run, ()).await })),
    )
    .await
    .expect("sync host import during shutdown deadlocked")
    .expect("sync host import during shutdown failed");
    assert_eq!(other_calls.load(Ordering::SeqCst), 1);

    other
        .shutdown(|_| Box::pin(async move { Ok(()) }))
        .await
        .expect("shut down test store");
}

/// A guest task left running by an earlier root must not import in the chain of
/// whichever root happens to be active on its Store.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn background_guest_task_does_not_join_a_later_root() {
    let engine = test_engine();
    let component = Component::new(&engine, host_call_component(true)).expect("test component");
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let recorded = Arc::new(Mutex::new(None));
    let imported = Arc::new(Notify::new());
    let (host_started, host_release, host_recorded, host_imported) = (
        Arc::clone(&started),
        Arc::clone(&release),
        Arc::clone(&recorded),
        Arc::clone(&imported),
    );
    let mut linker = Linker::<TestHostState>::new(&engine);
    linker
        .root()
        .func_wrap_concurrent("host", move |_, ()| {
            let (started, release, recorded, imported) = (
                Arc::clone(&host_started),
                Arc::clone(&host_release),
                Arc::clone(&host_recorded),
                Arc::clone(&host_imported),
            );
            Box::pin(async move {
                started.notify_one();
                release.notified().await;
                *recorded.lock().expect("recorded lock") = Some(ReentryContext::current());
                imported.notify_one();
                Ok(())
            })
        })
        .expect("link host function");
    let mut wasm_store = Store::new(&engine, TestHostState);
    let instance = linker
        .instantiate_async(&mut wasm_store, &component)
        .await
        .expect("instantiate test component");
    let run = instance
        .get_typed_func::<(), ()>(&mut wasm_store, "run")
        .expect("run export");
    let store = TestStore::new(wasm_store).await;

    store
        .call_guest(move |scope| {
            let task = scope
                .accessor()
                .spawn(async move |accessor| run.call_concurrent(accessor, ()).await);
            Box::pin(async move { task.map(drop) })
        })
        .await
        .expect("leave a guest task running");
    started.notified().await;

    // The import resolves while a later root is active on the same Store.
    store
        .call_guest(move |_| {
            Box::pin(async move {
                release.notify_one();
                imported.notified().await;
                Ok(())
            })
        })
        .await
        .expect("later root");
    assert_eq!(
        *recorded.lock().expect("recorded lock"),
        Some(None),
        "the background task's import ran in the later root's chain"
    );

    store
        .shutdown(|_| Box::pin(async { Ok(()) }))
        .await
        .expect("shut down test store");
}

/// A guest task outliving its packet callback must not claim the writer, which no longer waits.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn guest_task_outliving_its_packet_callback_loses_the_writer() {
    let engine = test_engine();
    let component = Component::new(&engine, host_call_component(true)).expect("test component");
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let recorded = Arc::new(Mutex::new(None));
    let imported = Arc::new(Notify::new());
    let (host_started, host_release, host_recorded, host_imported) = (
        Arc::clone(&started),
        Arc::clone(&release),
        Arc::clone(&recorded),
        Arc::clone(&imported),
    );
    let mut linker = Linker::<TestHostState>::new(&engine);
    linker
        .root()
        .func_wrap_concurrent("host", move |_, ()| {
            let (started, release, recorded, imported) = (
                Arc::clone(&host_started),
                Arc::clone(&host_release),
                Arc::clone(&host_recorded),
                Arc::clone(&host_imported),
            );
            Box::pin(async move {
                started.notify_one();
                release.notified().await;
                *recorded.lock().expect("recorded lock") = Some(super::current_packet_writer());
                imported.notify_one();
                Ok(())
            })
        })
        .expect("link host function");
    let mut wasm_store = Store::new(&engine, TestHostState);
    let instance = linker
        .instantiate_async(&mut wasm_store, &component)
        .await
        .expect("instantiate test component");
    let run = instance
        .get_typed_func::<(), ()>(&mut wasm_store, "run")
        .expect("run export");
    let store = TestStore::new(wasm_store).await;

    // The callback drops its guest call while the import is suspended, then returns.
    let callback_started = Arc::clone(&started);
    store
        .call_guest_from_packet_writer(Some(42), move |mut guest| {
            Box::pin(async move {
                let call = guest.call(run, ());
                tokio::pin!(call);
                tokio::select! {
                    result = &mut call => result,
                    () = callback_started.notified() => Ok(()),
                }
            })
        })
        .await
        .expect("packet callback");

    store
        .call_guest(move |_| {
            Box::pin(async move {
                release.notify_one();
                imported.notified().await;
                Ok(())
            })
        })
        .await
        .expect("later root");
    assert_eq!(
        *recorded.lock().expect("recorded lock"),
        Some(None),
        "the import claimed a writer that no longer waits"
    );

    store
        .shutdown(|_| Box::pin(async { Ok(()) }))
        .await
        .expect("shut down test store");
}

/// A native import from a native export runs one level below the export's guest call.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_import_consumes_a_depth_level() {
    let policy = LegacySyncReentry::new();
    let store = legacy_store(test_store(), &policy).await;
    let handle = store.handle();
    let limit_handle = store.handle();
    let (outer, inner) = store
        .call_guest(move |mut guest| {
            Box::pin(async move {
                let outer = ReentryContext::current().expect("a guest call runs in a chain");
                let inner = guest
                    .call_native_concurrent(move || {
                        handle.run_with_accessor_blocking(|_| {
                            Box::pin(async { Ok(ReentryContext::current()) })
                        })
                    })
                    .await?
                    .expect("the native import runs in the export's chain");
                let at_limit = ReentryContext {
                    depth: MAX_SYNC_REENTRY_DEPTH,
                    ..outer
                };
                let error = scope(
                    at_limit,
                    limit_handle.run_with_accessor(|_| Box::pin(async { Ok(()) })),
                )
                .await
                .expect_err("a native import at the depth limit must not run");
                assert!(error.to_string().contains("maximum depth"));
                Ok((outer, inner))
            })
        })
        .await
        .expect("native import");
    assert_eq!(inner.chain_id, outer.chain_id);
    assert_eq!(inner.depth, outer.depth + 1);

    store
        .shutdown(|_| Box::pin(async { Ok(()) }))
        .await
        .expect("shut down test store");
}

/// A native import consumes one depth level, even when its host work goes through the
/// active-context helpers as well.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_import_through_host_helpers_consumes_one_depth_level() {
    let policy = LegacySyncReentry::new();
    let store = legacy_store(test_store(), &policy).await;
    let handle = store.handle();
    let helpers = store.handle();
    let (outer, awaited, blocking) = store
        .call_guest(move |mut guest| {
            Box::pin(async move {
                let outer = ReentryContext::current().expect("a guest call runs in a chain");
                let (awaited, blocking) = guest
                    .call_native_concurrent(move || {
                        handle.run_with_accessor_blocking(move |_| {
                            Box::pin(async move {
                                let awaited = helpers
                                    .in_active_context(async { ReentryContext::current() })
                                    .await?;
                                let blocking = helpers
                                    .spawn_blocking_in_active_context(ReentryContext::current)
                                    .await?;
                                Ok((awaited, blocking))
                            })
                        })
                    })
                    .await?;
                Ok((outer, awaited, blocking))
            })
        })
        .await
        .expect("native import");
    for inner in [awaited, blocking] {
        let inner = inner.expect("the host work runs in the export's chain");
        assert_eq!(inner.chain_id, outer.chain_id);
        assert_eq!(inner.depth, outer.depth + 1);
    }

    store
        .shutdown(|_| Box::pin(async { Ok(()) }))
        .await
        .expect("shut down test store");
}

/// Blocking host work outlives a cancelled import, so it keeps its chain's admission: a
/// later root cannot take it and then wait for that work.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelled_blocking_import_keeps_its_chain() {
    let policy = LegacySyncReentry::new();
    let importing = legacy_store(test_store(), &policy).await;
    let other = legacy_store(test_store(), &policy).await;
    let later = legacy_store(test_store(), &policy).await;
    let (gate, gate_open) = std::sync::mpsc::channel::<()>();
    let (done, finished) = tokio::sync::oneshot::channel();
    let work_done = Arc::new(Notify::new());

    let handle = importing.handle();
    let callee = other.clone();
    let signal = Arc::clone(&work_done);
    let root = importing
        .call_guest(move |_| {
            Box::pin(async move {
                let root = ReentryContext::current().expect("a guest call runs in a chain");
                let runtime = tokio::runtime::Handle::current();
                let import = handle.spawn_blocking_in_active_context(move || {
                    let _ = gate_open.recv();
                    let result = runtime.block_on(timeout(
                        Duration::from_secs(1),
                        callee.call_guest(|_| Box::pin(async { Ok(ReentryContext::current()) })),
                    ));
                    signal.notify_one();
                    let _ = done.send(result);
                });
                // The guest cancels the import; the blocking work keeps running.
                assert!(
                    timeout(Duration::from_millis(10), import).await.is_err(),
                    "the blocking work is still waiting for its gate"
                );
                Ok(root)
            })
        })
        .await
        .expect("root call");

    // A later root that waits for the blocking work must not hold the admission meanwhile.
    let later_root = later.clone();
    let later_call = tokio::spawn(async move {
        later_root
            .call_guest(move |_| {
                Box::pin(async move {
                    timeout(Duration::from_secs(2), work_done.notified())
                        .await
                        .map_err(|_| wasmtime::Error::msg("blocking work never finished"))
                })
            })
            .await
    });
    tokio::time::sleep(Duration::from_millis(50)).await;

    gate.send(()).expect("open the blocking work's gate");
    let callee_context = timeout(Duration::from_secs(5), finished)
        .await
        .expect("blocking work did not finish")
        .expect("blocking work result")
        .expect("callback into another plugin waited for a new root admission")
        .expect("callback into another plugin failed")
        .expect("the callback runs in a chain");
    // Without the lease the callback would have taken a fresh root admission.
    assert_eq!(
        callee_context.chain_id, root.chain_id,
        "the callback left the importing root's chain"
    );
    later_call
        .await
        .expect("later root task")
        .expect("later root");

    for store in [importing, other, later] {
        store
            .shutdown(|_| Box::pin(async { Ok(()) }))
            .await
            .expect("shut down test store");
    }
}

/// A native export abandoned by its guest call keeps its chain: blocking host work it
/// starts can still call into other plugins while the export holds the admission.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn abandoned_native_export_keeps_its_chain() {
    let policy = LegacySyncReentry::new();
    let exporting = legacy_store(test_store(), &policy).await;
    let other = legacy_store(test_store(), &policy).await;
    let (gate, gate_open) = std::sync::mpsc::channel::<()>();
    let (done, finished) = tokio::sync::oneshot::channel();

    let handle = exporting.handle();
    let callee = other.clone();
    let root = exporting
        .call_guest(move |mut guest| {
            Box::pin(async move {
                let root = ReentryContext::current().expect("a guest call runs in a chain");
                let export = guest.call_native_concurrent(move || {
                    let _ = gate_open.recv();
                    let blocking = handle.clone();
                    let result = handle.run_with_accessor_blocking(move |_| {
                        Box::pin(async move {
                            let runtime = tokio::runtime::Handle::current();
                            blocking
                                .spawn_blocking_in_active_context(move || {
                                    runtime.block_on(timeout(
                                        Duration::from_secs(1),
                                        callee.call_guest(|_| {
                                            Box::pin(async { Ok(ReentryContext::current()) })
                                        }),
                                    ))
                                })
                                .await
                        })
                    });
                    let _ = done.send(result);
                    Ok(())
                });
                // The guest gives up on the export, which keeps running.
                assert!(
                    timeout(Duration::from_millis(10), export).await.is_err(),
                    "the export is still waiting for its gate"
                );
                Ok(root)
            })
        })
        .await
        .expect("root call");

    gate.send(()).expect("open the export's gate");
    let callee_context = timeout(Duration::from_secs(5), finished)
        .await
        .expect("abandoned export did not finish")
        .expect("export result")
        .expect("blocking host work")
        .expect("callback into another plugin waited for a new root admission")
        .expect("callback into another plugin failed")
        .expect("the callback runs in a chain");
    // Without the export's lease the callback would have taken a fresh root admission.
    assert_eq!(
        callee_context.chain_id, root.chain_id,
        "the callback left the export's chain"
    );

    for store in [exporting, other] {
        store
            .shutdown(|_| Box::pin(async { Ok(()) }))
            .await
            .expect("shut down test store");
    }
}

/// Work that outlives its root keeps the admission only for the grace period: a worker
/// that does not return cannot hold back every other root, and once the chain lost the
/// admission its callbacks wait for a fresh one instead of joining the old chain.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn detached_work_loses_the_admission_after_its_grace() {
    let policy = LegacySyncReentry::with_detached_grace(Duration::from_millis(100));
    let importing = legacy_store(test_store(), &policy).await;
    let other = legacy_store(test_store(), &policy).await;
    let later = legacy_store(test_store(), &policy).await;
    let (gate, gate_open) = std::sync::mpsc::channel::<()>();
    let (done, finished) = tokio::sync::oneshot::channel();

    let handle = importing.handle();
    let callee = other.clone();
    let root = importing
        .call_guest(move |_| {
            Box::pin(async move {
                let root = ReentryContext::current().expect("a guest call runs in a chain");
                let runtime = tokio::runtime::Handle::current();
                let import = handle.spawn_blocking_in_active_context(move || {
                    let _ = gate_open.recv();
                    let result = runtime.block_on(timeout(
                        Duration::from_secs(2),
                        callee.call_guest(|_| Box::pin(async { Ok(ReentryContext::current()) })),
                    ));
                    let _ = done.send(result);
                });
                // The guest cancels the import; the blocking work keeps waiting.
                assert!(
                    timeout(Duration::from_millis(10), import).await.is_err(),
                    "the blocking work is still waiting for its gate"
                );
                Ok(root)
            })
        })
        .await
        .expect("root call");

    timeout(
        Duration::from_secs(2),
        later.call_guest(|_| Box::pin(async { Ok(()) })),
    )
    .await
    .expect("detached work kept the admission past its grace")
    .expect("later root");

    gate.send(()).expect("open the blocking work's gate");
    let callee_context = timeout(Duration::from_secs(5), finished)
        .await
        .expect("blocking work did not finish")
        .expect("blocking work result")
        .expect("callback of the detached work never got admission")
        .expect("callback into another plugin failed")
        .expect("the callback runs in a chain");
    assert_ne!(
        callee_context.chain_id, root.chain_id,
        "the callback joined a chain that lost its admission"
    );

    for store in [importing, other, later] {
        store
            .shutdown(|_| Box::pin(async { Ok(()) }))
            .await
            .expect("shut down test store");
    }
}

/// A lease taken while the root is releasing its admission, after it found no leases out,
/// must not keep the admission without the grace period.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lease_taken_as_the_root_exits_does_not_outlive_the_grace() {
    let admission = RootAdmission::with_detached_grace(Duration::from_millis(100));
    let root = admission.acquire_root().await.expect("root admission");
    let context = root.context();
    let late = Arc::new(Mutex::new(None));
    let (hook_admission, hook_late) = (admission.clone(), Arc::clone(&late));
    before_root_release(move || {
        *hook_late.lock().expect("late lease lock") = hook_admission.lease(context);
    });
    drop(root);

    timeout(Duration::from_secs(2), admission.acquire_root())
        .await
        .expect("a lease taken as the root exited kept the admission")
        .expect("next root admission");
    drop(late);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn context_of_a_finished_root_waits_for_admission() {
    let policy = LegacySyncReentry::new();
    let finished = legacy_store(test_store(), &policy).await;
    let holder = legacy_store(test_store(), &policy).await;
    let other = legacy_store(test_store(), &policy).await;

    // A job that outlived its root (cancelled waiter, abandoned call) still holds this copy.
    let stale = finished
        .call_guest(|_| Box::pin(async { Ok(ReentryContext::current()) }))
        .await
        .expect("finished root")
        .expect("a guest call runs in a chain");

    let holding = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let (started, done) = (Arc::clone(&holding), Arc::clone(&release));
    let holder_call = holder.clone();
    let root = tokio::spawn(async move {
        holder_call
            .call_guest(move |_| {
                Box::pin(async move {
                    started.notify_one();
                    done.notified().await;
                    Ok(())
                })
            })
            .await
    });
    holding.notified().await;

    let entered = Arc::new(AtomicBool::new(false));
    let entered_in_guest = Arc::clone(&entered);
    let other_call = other.clone();
    let stale_call = scope(
        stale,
        other_call.call_guest(move |_| {
            Box::pin(async move {
                entered_in_guest.store(true, Ordering::SeqCst);
                Ok(())
            })
        }),
    );
    tokio::pin!(stale_call);
    assert!(
        timeout(Duration::from_millis(100), &mut stale_call)
            .await
            .is_err(),
        "a context whose root ended entered while another root held the admission"
    );
    assert!(!entered.load(Ordering::SeqCst));

    release.notify_one();
    root.await.expect("holder task").expect("holder root");
    timeout(Duration::from_secs(2), stale_call)
        .await
        .expect("stale context call after the holder released")
        .expect("stale context call failed");
    assert!(entered.load(Ordering::SeqCst));

    for store in [finished, holder, other] {
        store
            .shutdown(|_| Box::pin(async { Ok(()) }))
            .await
            .expect("shut down test store");
    }
}

#[test]
fn detached_admission_expires_without_a_runtime_timer() {
    let admission = RootAdmission::with_detached_grace(Duration::from_millis(20));
    let lease = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("timerless runtime")
        .block_on(async {
            let root = admission.acquire_root().await.expect("root");
            let lease = root.clone();
            drop(root);
            lease
        });
    tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("waiting runtime")
        .block_on(async {
            timeout(Duration::from_secs(2), admission.acquire_root())
                .await
                .expect("detached admission did not expire")
                .expect("next root");
        });
    drop(lease);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn queued_guest_cannot_start_after_its_chain_expires() {
    let policy = LegacySyncReentry::with_detached_grace(Duration::from_millis(20));
    let store = legacy_store(test_store(), &policy).await;
    let root = policy.acquire_root().await.expect("root");
    let (started, ready) = tokio::sync::oneshot::channel();
    let (release, gate) = std::sync::mpsc::channel();
    let paused = store.clone();
    let blocker = tokio::spawn(async move {
        paused
            .call(move |_| {
                let _ = started.send(());
                gate.recv_timeout(Duration::from_secs(5))
                    .expect("release Store");
            })
            .await
    });
    ready.await.expect("Store busy");
    let queued = scope(
        root.context(),
        store.call_guest(|_| Box::pin(async { Ok(()) })),
    );
    tokio::pin!(queued);
    assert!(queued.as_mut().now_or_never().is_none());
    drop(root);
    let next = timeout(Duration::from_secs(2), policy.acquire_root())
        .await
        .expect("grace expired")
        .expect("next root");
    release.send(()).expect("resume Store");
    blocker.await.expect("blocker task").expect("blocker");
    let error = timeout(Duration::from_secs(2), queued)
        .await
        .expect("queued call completed")
        .expect_err("expired call entered another root");
    assert!(error.to_string().contains("admission expired"));
    drop(next);
    store
        .shutdown(|_| Box::pin(async { Ok(()) }))
        .await
        .expect("Store still usable");
}

#[tokio::test]
async fn expired_guest_cannot_drain_its_own_store() {
    let policy = LegacySyncReentry::with_detached_grace(Duration::from_millis(20));
    let store = legacy_store(test_store(), &policy).await;
    let root = policy.acquire_root().await.expect("root");
    let target = store.clone();
    let call = scope(
        root.context(),
        store.call_guest(move |_| {
            Box::pin(async move {
                drop(root);
                drop(policy.acquire_root().await?);
                target.shutdown(|_| Box::pin(async { Ok(()) })).await
            })
        }),
    );
    let error = timeout(Duration::from_secs(2), call)
        .await
        .expect("guest waiting on its own shutdown")
        .expect_err("self-shutdown must be rejected");
    assert!(
        error
            .to_string()
            .contains("active in the current causal chain")
    );
    store
        .shutdown(|_| Box::pin(async { Ok(()) }))
        .await
        .expect("external shutdown");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn accepted_job_of_a_finished_root_does_not_block_shutdown() {
    let policy = LegacySyncReentry::with_detached_grace(Duration::from_millis(20));
    let root = legacy_store(test_store(), &policy).await;
    let target = legacy_store(test_store(), &policy).await;
    let other = legacy_store(test_store(), &policy).await;
    let gate = Arc::new(Notify::new());

    let (job_target, job_other, job_gate) = (target.clone(), other.clone(), Arc::clone(&gate));
    root.call_guest(move |_| {
        Box::pin(async move {
            let job = job_target.run_with_accessor(move |_| {
                Box::pin(async move {
                    job_gate.notified().await;
                    job_other.call_guest(|_| Box::pin(async { Ok(()) })).await
                })
            });
            // The caller gives up; the accepted job outlives this root.
            assert!(job.now_or_never().is_none());
            Ok(())
        })
    })
    .await
    .expect("root call");

    // Wait for expiry so the callback must acquire a new permit during draining.
    drop(
        timeout(Duration::from_secs(2), policy.acquire_root())
            .await
            .expect("grace expired")
            .expect("admit next root"),
    );
    let watch = target.handle();
    let shutdown =
        tokio::spawn(async move { target.shutdown(|_| Box::pin(async { Ok(()) })).await });
    timeout(Duration::from_secs(2), async {
        while watch.state() != DriverState::Draining {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("shutdown started draining");
    gate.notify_one();
    timeout(Duration::from_secs(2), shutdown)
        .await
        .expect("shutdown waits on an accepted job that waits on the shutdown's admission")
        .expect("shutdown task")
        .expect("shutdown result");

    for store in [root, other] {
        store
            .shutdown(|_| Box::pin(async { Ok(()) }))
            .await
            .expect("shut down test store");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn active_context_recursion_is_bounded_and_releases_admission() {
    timeout(Duration::from_secs(10), async {
        for blocking in [false, true] {
            {
                let policy = LegacySyncReentry::new();
                let driver = legacy_store(test_store(), &policy).await;
                let unrelated = legacy_store(test_store(), &policy).await;
                let owner = pumpkin_scheduler::RegionOwner::new(
                    pumpkin_scheduler::RegionRoute {
                        id: pumpkin_scheduler::RegionDomainId::new(37),
                        generation: 1,
                    },
                    (),
                );
                let session = owner.begin(owner.route()).await.expect("reserve region");
                session
                    .context()
                    .scope(nested_active_context_call(driver.clone(), 2, blocking))
                    .await
                    .expect("bounded callbacks should complete");
                let error = nested_active_context_call(
                    driver.clone(),
                    MAX_SYNC_REENTRY_DEPTH + 1,
                    blocking,
                )
                .await
                .expect_err("recursive callbacks must reach the depth limit");
                assert!(error.to_string().contains("maximum depth"));
                unrelated
                    .call_guest(|_| Box::pin(async { Ok(()) }))
                    .await
                    .expect("depth failure must release root admission");
                for store in [driver, unrelated] {
                    store
                        .shutdown(|_| Box::pin(async { Ok(()) }))
                        .await
                        .expect("shut down store after depth failure");
                }
            }
        }
    })
    .await
    .expect("active-context recursion must not strand the Store driver");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_drains_accepted_work() {
    timeout(Duration::from_secs(10), async {
        shutdown_waits_for_in_flight_guest_call_and_rejects_new_work().await;
        explicit_discard_drains_accepted_work().await;
        owner_drop_drains_accepted_work().await;

        shutdown_waits_for_background_component_call().await;
    })
    .await
    .expect("Store shutdown scenarios timed out");
}

async fn startup_task_loss_is_reported() {
    let started = LegacyStore::start(
        test_store(),
        LegacySyncReentry::new(),
        Arc::new(DroppingSpawner),
    )
    .await;
    let error = started
        .err()
        .expect("a discarded driver task should not start");
    assert!(error.to_string().contains("ended without reporting"));
}

async fn active_driver_task_loss_is_reported() {
    let driver_abort = Arc::new(Mutex::new(None));
    let spawner = Arc::new(AbortRecordingSpawner {
        runtime: tokio::runtime::Handle::current(),
        driver_abort: Arc::clone(&driver_abort),
    });
    let executor = LegacyStore::start(test_store(), LegacySyncReentry::new(), spawner)
        .await
        .expect("start test Store driver");
    let handle = executor.handle();
    let started = Arc::new(Notify::new());
    let never_release = Arc::new(Notify::new());

    let call_handle = handle.clone();
    let call_started = Arc::clone(&started);
    let call_release = Arc::clone(&never_release);
    let active = tokio::spawn(async move {
        call_handle
            .call_guest(move |_| {
                Box::pin(async move {
                    call_started.notify_one();
                    call_release.notified().await;
                    Ok(())
                })
            })
            .await
    });
    started.notified().await;

    driver_abort
        .lock()
        .expect("driver abort lock")
        .take()
        .expect("driver abort handle")
        .abort();
    let call_error = active
        .await
        .expect("active call task")
        .expect_err("driver cancellation should fail the active call");
    assert!(call_error.to_string().contains("ended without reporting"));

    let retained = driver_failure(executor.state()).expect("expected a failed driver");
    assert!(retained.to_string().contains("ended without reporting"));
    let mut join = handle.driver_join();
    assert_eq!(
        join.wait().await.expect_err("driver join should fail"),
        retained
    );
}

#[expect(clippy::panic, reason = "the Store call panics on purpose")]
async fn driver_panic_is_reported() {
    let store = TestStore::new(test_store()).await;
    let handle = store.handle();
    let call_error = timeout(
        Duration::from_secs(2),
        handle.call_guest::<(), _>(|_| panic!("intentional Store driver panic")),
    )
    .await
    .expect("panicked Store driver call timed out")
    .expect_err("panicked Store driver call should fail");
    assert!(call_error.to_string().contains("ended without reporting"));

    let retained = driver_failure(store.state()).expect("expected a failed driver");
    let mut join = store.driver_join();
    assert_eq!(
        join.wait().await.expect_err("driver join should fail"),
        retained
    );
    let later_error = handle
        .call(|_| ())
        .await
        .expect_err("later calls should retain the driver failure");
    assert!(later_error.to_string().contains("ended without reporting"));
}

#[allow(clippy::too_many_lines)]
async fn owned_resource_lifecycle_retires_store_on_trap() {
    let engine = test_engine();
    let component = Component::new(&engine, owned_resource_component()).expect("test component");
    let resource_drops = Arc::new(AtomicUsize::new(0));
    let store_dropped = Arc::new(AtomicBool::new(false));
    let mut linker = Linker::<BoundaryState>::new(&engine);
    linker
        .root()
        .resource(
            "resource",
            ResourceType::host::<BoundaryResource>(),
            |store, rep| {
                assert!(matches!(rep, 11 | 22 | 33 | 44));
                store.data().resource_drops.fetch_add(1, Ordering::SeqCst);
                Ok(())
            },
        )
        .expect("link host resource");
    let mut store = Store::new(
        &engine,
        BoundaryState {
            resource_drops: Arc::clone(&resource_drops),
            store_dropped: Arc::clone(&store_dropped),
        },
    );
    let instance = linker
        .instantiate_async(&mut store, &component)
        .await
        .expect("instantiate test component");
    let drop_resource = instance
        .get_typed_func::<(Resource<BoundaryResource>,), ()>(&mut store, "drop")
        .expect("drop export");
    let return_resource = instance
        .get_typed_func::<(Resource<BoundaryResource>,), (Resource<BoundaryResource>,)>(
            &mut store, "return",
        )
        .expect("return export");
    let trap = instance
        .get_typed_func::<(Resource<BoundaryResource>,), ()>(&mut store, "trap")
        .expect("trap export");
    let retain = instance
        .get_typed_func::<(Resource<BoundaryResource>,), ()>(&mut store, "retain")
        .expect("retain export");
    let drop_retained = instance
        .get_typed_func::<(), ()>(&mut store, "drop-retained")
        .expect("drop-retained export");
    let driver = LegacyStore::start(
        store,
        LegacySyncReentry::new(),
        Arc::new(TestSpawner {
            runtime: tokio::runtime::Handle::current(),
        }),
    )
    .await
    .expect("start test Store driver");
    let handle = driver.handle();

    let setup_error = driver
        .call_guest(|_| Box::pin(async move { Err::<(), _>(wasmtime::Error::msg("setup failed")) }))
        .await
        .expect_err("pre-call setup should fail");
    assert!(setup_error.to_string().contains("setup failed"));
    assert_eq!(driver.state(), DriverState::Accepting);
    driver
        .call_guest(|_| Box::pin(async move { Ok(()) }))
        .await
        .expect("pre-call setup failure should leave the store usable");

    driver
        .call_guest(move |mut context| {
            Box::pin(async move { context.call(drop_resource, (Resource::new_own(11),)).await })
        })
        .await
        .expect("guest should drop the owned resource");
    assert_eq!(resource_drops.load(Ordering::SeqCst), 1);

    let (returned,) = driver
        .call_guest(move |mut context| {
            Box::pin(async move {
                context
                    .call(return_resource, (Resource::new_own(22),))
                    .await
            })
        })
        .await
        .expect("guest should return the owned resource");
    assert_eq!(returned.rep(), 22);
    assert!(returned.owned());
    assert_eq!(resource_drops.load(Ordering::SeqCst), 1);

    driver
        .call_guest(move |mut context| {
            Box::pin(async move { context.call(drop_resource, (returned,)).await })
        })
        .await
        .expect("returned ownership should be droppable");
    assert_eq!(resource_drops.load(Ordering::SeqCst), 2);

    driver
        .call_guest(move |mut context| {
            Box::pin(async move { context.call(retain, (Resource::new_own(44),)).await })
        })
        .await
        .expect("guest should retain ownership across calls");
    assert_eq!(resource_drops.load(Ordering::SeqCst), 2);
    driver
        .call_guest(move |mut context| {
            Box::pin(async move { context.call(drop_retained, ()).await })
        })
        .await
        .expect("guest should drop retained ownership later");
    assert_eq!(resource_drops.load(Ordering::SeqCst), 3);

    let call_error = driver
        .call_guest(move |mut context| {
            Box::pin(async move { context.call(trap, (Resource::new_own(33),)).await })
        })
        .await
        .expect_err("guest call should fail");
    assert!(
        call_error.to_string().contains("wasm backtrace"),
        "{call_error}"
    );

    let later_call_ran = Arc::new(AtomicBool::new(false));
    let ran = Arc::clone(&later_call_ran);
    let immediate_error = handle
        .call_guest(move |_| {
            ran.store(true, Ordering::Release);
            Box::pin(async move { Ok(()) })
        })
        .await
        .expect_err("a call after a guest trap should be rejected");
    assert!(
        immediate_error.to_string().contains("guest call")
            || immediate_error.to_string().contains("wasm backtrace"),
        "{immediate_error}"
    );
    assert!(!later_call_ran.load(Ordering::Acquire));

    let mut join = driver.driver_join();
    let retained = join.wait().await.expect_err("driver should fail");
    assert!(
        retained.to_string().contains("wasm backtrace"),
        "{retained}"
    );
    // Trapping does not run the destructor for a guest-held handle. Its
    // backing host data is released when the failed Store is dropped.
    assert!(store_dropped.load(Ordering::Acquire));
    assert_eq!(resource_drops.load(Ordering::SeqCst), 3);
    assert_eq!(driver.state(), DriverState::Failed(Arc::clone(&retained)));

    let later_error = handle
        .call(|_| ())
        .await
        .expect_err("later calls should retain the guest failure");
    assert!(
        later_error.to_string().contains("wasm backtrace"),
        "{later_error}"
    );
}

fn shutdown_does_not_hide_terminal_failure() {
    let error = super::executor::reconcile_shutdown_result(
        Ok(Ok("finalized")),
        Err(Arc::new(DriverError::new("late driver failure"))),
    )
    .expect_err("terminal driver failure should override finalizer success");
    assert!(error.to_string().contains("driver failed"), "{error}");
    assert!(error.to_string().contains("late driver failure"), "{error}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_failure_is_retained() {
    terminal_failure_scenario().await;
}

async fn terminal_failure_scenario() {
    startup_task_loss_is_reported().await;
    active_driver_task_loss_is_reported().await;
    driver_panic_is_reported().await;
    owned_resource_lifecycle_retires_store_on_trap().await;
    shutdown_does_not_hide_terminal_failure();

    let store = TestStore::new(test_store()).await;
    let handle = store.handle();
    let shutdown_error = store
        .shutdown(|_| {
            Box::pin(async move {
                Err::<(), _>(
                    wasmtime::Error::msg("underlying finalizer failure")
                        .context("finalizer failed"),
                )
            })
        })
        .await
        .expect_err("finalizer failure should fail shutdown");
    assert!(shutdown_error.to_string().contains("finalizer failed"));

    let retained = driver_failure(store.state()).expect("expected a failed driver");
    assert!(retained.to_string().contains("finalizer failed"));
    assert!(
        retained
            .to_string()
            .contains("underlying finalizer failure")
    );

    let mut join = store.driver_join();
    let joined = join.wait().await.expect_err("driver join should fail");
    assert_eq!(joined, retained);

    let call_error = handle
        .call(|_| ())
        .await
        .expect_err("future calls should retain the driver failure");
    assert!(call_error.to_string().contains("finalizer failed"));
}

fn driver_failure(state: DriverState) -> Option<Arc<DriverError>> {
    match state {
        DriverState::Failed(error) => Some(error),
        _ => None,
    }
}

#[tokio::test]
async fn concurrent_calls_keep_separate_leases() -> wasmtime::Result<()> {
    let admission = RootAdmission::concurrent();
    let first = admission.acquire_root().await?;
    let second = admission.acquire_root().await?;
    let context = first.context();
    let callback = admission.lease(context).expect("first callback");

    drop(first);
    assert!(callback.is_current());
    assert!(second.is_current());
    drop(callback);
    assert!(admission.lease(context).is_none());
    assert!(admission.lease(second.context()).is_some());
    Ok(())
}

#[allow(clippy::unwrap_used, clippy::panic)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn guest_and_host_calls_preserve_the_origin_region() {
    use pumpkin_scheduler::{RegionContext, RegionDomainId, RegionOwner, RegionRoute};

    timeout(Duration::from_secs(10), async {
        let driver = TestStore::new(test_store()).await;
        let other = TestStore::new(test_store()).await;
        let route = RegionRoute {
            id: RegionDomainId::new(42),
            generation: 3,
        };
        let owner = RegionOwner::new(route, 0u32);
        let session = owner.begin(route).await.unwrap();
        let context = session.context();
        let callback_owner = owner.clone();
        let callback_driver = driver.clone();
        let unrelated = other.handle();
        context
            .clone()
            .scope(driver.call_guest(move |_| {
                assert!(unrelated.active_region_context().is_none());
                assert_eq!(RegionContext::current().unwrap().route(), route);
                Box::pin(async move {
                    tokio::task::yield_now().await;
                    assert_eq!(RegionContext::current().unwrap().route(), route);
                    callback_driver
                        .in_active_context(async {
                            let current = RegionContext::current().unwrap();
                            callback_owner
                                .step_in(&current, None, |state, _| *state += 1)
                                .unwrap();
                        })
                        .await?;
                    let blocking_owner = callback_owner.clone();
                    callback_driver
                        .spawn_blocking_in_active_context(move || {
                            let current = RegionContext::current().unwrap();
                            blocking_owner
                                .step_in(&current, None, |state, _| *state += 1)
                                .unwrap();
                        })
                        .await?;
                    Ok(())
                })
            }))
            .await
            .unwrap();
        other
            .shutdown(|_| Box::pin(async { Ok(()) }))
            .await
            .unwrap();
        assert!(RegionContext::current().is_none());
        assert_eq!(session.step(None, |state, _| *state).unwrap(), 2);
        // A later Store operation must not inherit the previous call's owner.
        driver
            .call(|_| assert!(RegionContext::current().is_none()))
            .await
            .unwrap();
        driver
            .call_guest(|_| {
                Box::pin(async {
                    assert!(RegionContext::current().is_none());
                    Ok(())
                })
            })
            .await
            .unwrap();
        let callback_owner = owner.clone();
        context
            .clone()
            .scope(driver.call(move |_| {
                callback_owner
                    .step_in(&RegionContext::current().unwrap(), None, |state, _| {
                        *state += 1;
                    })
                    .unwrap();
            }))
            .await
            .unwrap();
        assert_eq!(session.step(None, |state, _| *state).unwrap(), 3);
        drop(session);
        let error = context
            .scope(driver.call_guest::<(), _>(|_| panic!("expired region ran a guest call")))
            .await
            .unwrap_err();
        assert!(matches!(
            error.downcast_ref::<pumpkin_scheduler::SchedulerError>(),
            Some(pumpkin_scheduler::SchedulerError::InactiveRegionContext)
        ));
        driver
            .shutdown(|_| Box::pin(async { Ok(()) }))
            .await
            .unwrap();
    })
    .await
    .expect("region context propagation timed out");
}

#[allow(clippy::unwrap_used, clippy::panic)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn interleaved_component_calls_keep_their_own_region_origins() {
    use pumpkin_scheduler::{RegionContext, RegionDomainId, RegionOwner, RegionRoute};
    timeout(Duration::from_secs(10), async {
        let engine = test_engine();
        let component = Component::new(&engine, host_call_component(true)).unwrap();
        let mut store = Store::new(&engine, TestHostState);
        let driver_slot = Arc::new(OnceLock::<TestStore>::new());
        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        let mut sessions = Vec::new();
        let mut functions = Vec::new();
        for id in 1..=2 {
            let route = RegionRoute {
                id: RegionDomainId::new(id),
                generation: 1,
            };
            let owner = RegionOwner::new(route, 0u32);
            sessions.push(owner.begin(route).await.unwrap());
            let mut linker = Linker::<TestHostState>::new(&engine);
            let driver_slot = driver_slot.clone();
            let barrier = barrier.clone();
            linker
                .root()
                .func_wrap_concurrent("host", move |_, ()| {
                    let driver = driver_slot.get().unwrap().clone();
                    let barrier = barrier.clone();
                    let owner = owner.clone();
                    Box::pin(async move {
                        std::thread::scope(|threads| {
                            threads.spawn(|| assert!(driver.active_region_context().is_none()));
                        });
                        barrier.wait().await;
                        driver
                            .in_active_context(async {
                                tokio::task::yield_now().await;
                                let context = RegionContext::current().unwrap();
                                assert_eq!(context.route(), route);
                                owner
                                    .step_in(&context, None, |state, _| *state += 1)
                                    .unwrap();
                            })
                            .await?;
                        driver
                            .spawn_blocking_in_active_context(move || {
                                let context = RegionContext::current().unwrap();
                                assert_eq!(context.route(), route);
                                owner
                                    .step_in(&context, None, |state, _| *state += 1)
                                    .unwrap();
                            })
                            .await?;
                        Ok(())
                    })
                })
                .unwrap();
            let instance = linker
                .instantiate_async(&mut store, &component)
                .await
                .unwrap();
            functions.push(
                instance
                    .get_typed_func::<(), ()>(&mut store, "run")
                    .unwrap(),
            );
        }
        let driver = TestStore::new(store).await;
        assert!(driver_slot.set(driver.clone()).is_ok());
        let contexts: Vec<_> = sessions
            .iter()
            .map(pumpkin_scheduler::RegionSession::context)
            .collect();
        driver
            .call_guest(move |scope| {
                let accessor = scope.accessor();
                Box::pin(async move {
                    let first = contexts[0]
                        .clone()
                        .scope(functions[0].call_concurrent(accessor, ()));
                    let second = contexts[1]
                        .clone()
                        .scope(functions[1].call_concurrent(accessor, ()));
                    futures::try_join!(first, second)
                        .map_err(|error| wasmtime::Error::msg(format!("{error:#}")))?;
                    Ok(())
                })
            })
            .await
            .unwrap();
        for session in sessions {
            assert_eq!(session.step(None, |state, _| *state).unwrap(), 2);
        }
        driver
            .shutdown(|_| Box::pin(async { Ok(()) }))
            .await
            .unwrap();
    })
    .await
    .expect("interleaved region origins timed out");
}

#[tokio::test]
async fn async_import_keeps_its_region_after_the_guest_returns() -> wasmtime::Result<()> {
    use pumpkin_scheduler::{RegionContext, RegionDomainId, RegionOwner, RegionRoute};

    let policy = ReentryPolicy::new();
    let driver = TestStore::with_policy(test_store(), policy.clone()).await;
    let owner = RegionOwner::new(
        RegionRoute {
            id: RegionDomainId::new(9405),
            generation: 1,
        },
        (),
    );
    let session = owner.begin(owner.route()).await?;
    let handle = driver.handle();
    let import = session
        .context()
        .scope(driver.call_guest(move |_| {
            Box::pin(async move {
                let mut import = Box::pin(async move {
                    handle
                        .in_active_context(async {
                            tokio::task::yield_now().await;
                            let region = RegionContext::current().expect("missing import region");
                            drop(region.retain()?);
                            assert!(handle.active_region_context().is_some());
                            assert!(policy.inherited_context()?.is_some());
                            Ok::<_, wasmtime::Error>(())
                        })
                        .await?
                });
                assert!(futures::poll!(&mut import).is_pending());
                Ok(import)
            })
        }))
        .await?;
    drop(session);
    import.await?;
    drop(timeout(Duration::from_secs(2), owner.begin(owner.route())).await??);
    driver.shutdown(|_| Box::pin(async { Ok(()) })).await
}

#[tokio::test]
async fn expired_region_is_rejected_while_guest_admission_is_busy() -> wasmtime::Result<()> {
    use pumpkin_scheduler::{RegionDomainId, RegionOwner, RegionRoute, SchedulerError};

    let policy = ReentryPolicy::new();
    let driver = TestStore::with_policy(test_store(), policy.clone()).await;
    let owner = RegionOwner::new(
        RegionRoute {
            id: RegionDomainId::new(9403),
            generation: 1,
        },
        (),
    );
    let context = owner.begin(owner.route()).await?.context();
    let busy = policy.acquire_root().await?;
    let event = context.scope(driver.call_guest(|_| Box::pin(async { Ok(()) })));
    let error = timeout(Duration::from_secs(2), event)
        .await?
        .expect_err("expired region entered the guest");
    assert!(matches!(
        error.downcast_ref::<SchedulerError>(),
        Some(SchedulerError::InactiveRegionContext)
    ));
    drop(busy);
    driver.shutdown(|_| Box::pin(async { Ok(()) })).await
}

#[tokio::test]
async fn stopping_a_region_releases_callbacks_waiting_for_guest_admission() -> wasmtime::Result<()>
{
    use pumpkin_scheduler::{RegionDomainId, RegionOwner, RegionRoute};
    let policy = ReentryPolicy::new();
    let driver = TestStore::with_policy(test_store(), policy.clone()).await;
    let unloading = policy.acquire_root().await?;
    let owner = RegionOwner::new(
        RegionRoute {
            id: RegionDomainId::new(9402),
            generation: 1,
        },
        (),
    );
    let session = owner.begin(owner.route()).await?;
    let context = session.context();
    let invocation = context.retain()?;
    let mut event = Box::pin(context.scope(driver.call_guest(|_| Box::pin(async { Ok(()) }))));
    assert!(futures::poll!(&mut event).is_pending());
    owner.stop();
    let mut drain = Box::pin(owner.join());
    assert!(futures::poll!(&mut drain).is_pending());
    let err = timeout(Duration::from_secs(2), event)
        .await?
        .expect_err("stopped callback entered the guest");
    assert!(err.to_string().contains("waiting for plugin admission"));
    drop(invocation);
    timeout(Duration::from_secs(2), drain).await??;
    drop(unloading);
    driver.call_guest(|_| Box::pin(async { Ok(()) })).await?;
    driver.shutdown(|_| Box::pin(async { Ok(()) })).await
}

#[allow(clippy::unwrap_used, clippy::panic)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_roots_do_not_deadlock_on_region_admission() {
    use pumpkin_scheduler::{RegionDomainId, RegionOwner, RegionRoute};
    let policy = ReentryPolicy::concurrent();
    let global_store = TestStore::with_policy(test_store(), policy.clone()).await;
    let event_store = TestStore::with_policy(test_store(), policy).await;
    let owner = RegionOwner::new(
        RegionRoute {
            id: RegionDomainId::new(9401),
            generation: 1,
        },
        (),
    );
    let session = owner.begin(owner.route()).await.unwrap();
    let context = session.context();
    let (entered, ready) = tokio::sync::oneshot::channel();
    let global_driver = global_store.clone();
    let mut global = tokio::spawn(async move {
        global_driver
            .call_guest(move |_| {
                Box::pin(async move {
                    entered.send(()).unwrap();
                    owner
                        .run(owner.route(), |_| async { Ok(()) })
                        .await
                        .map_err(wasmtime::Error::msg)
                })
            })
            .await
    });
    ready.await.unwrap();
    let event_driver = event_store.clone();
    let mut event = tokio::spawn(async move {
        let result = context
            .scope(event_driver.call_guest(|_| Box::pin(async { Ok(()) })))
            .await;
        drop(session);
        result
    });
    let result = timeout(Duration::from_secs(5), async {
        let (global, event) = futures::join!(&mut global, &mut event);
        global.unwrap()?;
        event.unwrap()?;
        Ok::<_, wasmtime::Error>(())
    })
    .await;
    if result.is_err() {
        global.abort();
        event.abort();
    }
    global_store
        .shutdown(|_| Box::pin(async { Ok(()) }))
        .await
        .unwrap();
    event_store
        .shutdown(|_| Box::pin(async { Ok(()) }))
        .await
        .unwrap();
    assert!(
        matches!(result, Ok(Ok(()))),
        "region admission cycle did not finish: {result:?}"
    );
}

#[allow(clippy::unwrap_used, clippy::panic)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn independent_component_roots_keep_their_own_region_origins() {
    use pumpkin_scheduler::{RegionContext, RegionDomainId, RegionOwner, RegionRoute};
    timeout(Duration::from_secs(10), async {
        let engine = test_engine();
        let component = Component::new(&engine, host_call_component(true)).unwrap();
        let mut store = Store::new(&engine, TestHostState);
        let driver_slot = Arc::new(OnceLock::<TestStore>::new());
        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        let mut sessions = Vec::new();
        let mut functions = Vec::new();
        for id in 1..=2 {
            let route = RegionRoute {
                id: RegionDomainId::new(id),
                generation: 1,
            };
            let owner = RegionOwner::new(route, 0u32);
            sessions.push(owner.begin(route).await.unwrap());
            let mut linker = Linker::<TestHostState>::new(&engine);
            let driver_slot = driver_slot.clone();
            let barrier = barrier.clone();
            linker
                .root()
                .func_wrap_concurrent("host", move |_, ()| {
                    let driver = driver_slot.get().unwrap().clone();
                    let barrier = barrier.clone();
                    let owner = owner.clone();
                    Box::pin(async move {
                        barrier.wait().await;
                        driver
                            .in_active_context(async {
                                tokio::task::yield_now().await;
                                let context = RegionContext::current().unwrap();
                                assert_eq!(context.route(), route);
                                owner
                                    .step_in(&context, None, |state, _| *state += 1)
                                    .unwrap();
                            })
                            .await?;
                        driver
                            .spawn_blocking_in_active_context(move || {
                                let context = RegionContext::current().unwrap();
                                assert_eq!(context.route(), route);
                                owner
                                    .step_in(&context, None, |state, _| *state += 1)
                                    .unwrap();
                            })
                            .await?;
                        Ok(())
                    })
                })
                .unwrap();
            let instance = linker
                .instantiate_async(&mut store, &component)
                .await
                .unwrap();
            functions.push(
                instance
                    .get_typed_func::<(), ()>(&mut store, "run")
                    .unwrap(),
            );
        }
        let driver = TestStore::with_policy(store, ReentryPolicy::concurrent()).await;
        assert!(driver_slot.set(driver.clone()).is_ok());
        let calls = sessions
            .iter()
            .map(pumpkin_scheduler::RegionSession::context)
            .zip(functions)
            .map(|(context, function)| {
                let driver = driver.clone();
                async move {
                    context
                        .scope(driver.call_guest(move |scope| {
                            Box::pin(
                                async move { function.call_concurrent(scope.accessor(), ()).await },
                            )
                        }))
                        .await
                }
            });
        futures::future::try_join_all(calls).await.unwrap();
        for session in sessions {
            assert_eq!(session.step(None, |state, _| *state).unwrap(), 2);
        }
        driver
            .shutdown(|_| Box::pin(async { Ok(()) }))
            .await
            .unwrap();
    })
    .await
    .expect("independent region origins timed out");
}

#[allow(clippy::unwrap_used, clippy::panic)]
#[tokio::test]
async fn accepted_guest_keeps_its_region_when_the_caller_is_cancelled() {
    use pumpkin_scheduler::{RegionContext, RegionDomainId, RegionOwner, RegionRoute};
    use tokio::sync::oneshot;

    timeout(Duration::from_secs(5), async {
        let driver = TestStore::with_policy(test_store(), ReentryPolicy::concurrent()).await;
        let owner = RegionOwner::new(
            RegionRoute {
                id: RegionDomainId::new(9202),
                generation: 1,
            },
            0,
        );
        let session = owner.begin(owner.route()).await.unwrap();
        let (started, running) = oneshot::channel();
        let (release, resume) = oneshot::channel();
        let callback = owner.clone();
        let mut call = Box::pin(session.context().scope(driver.call_guest(move |_| {
            Box::pin(async move {
                started.send(()).unwrap();
                resume.await.unwrap();
                let context = RegionContext::current().unwrap();
                callback.step_in(&context, None, |state, _| *state += 1)?;
                Ok(())
            })
        })));
        tokio::select! {
            result = &mut call => panic!("guest finished before release: {result:?}"),
            ready = running => ready.unwrap(),
        }
        // The Store is busy, but this task is outside the guest's call chain.
        assert!(driver.active_region_context().is_none());
        drop(call);
        drop(session);
        let mut next = std::pin::pin!(owner.begin(owner.route()));
        assert!(futures::poll!(&mut next).is_pending());
        release.send(()).unwrap();
        let session = next.await.unwrap();
        assert_eq!(session.step(None, |state, _| *state).unwrap(), 1);
        driver
            .shutdown(|_| Box::pin(async { Ok(()) }))
            .await
            .unwrap();
    })
    .await
    .expect("guest did not release its region");
}

#[tokio::test]
async fn waiting_store_call_preserves_fifo_without_blocking_accessors() -> wasmtime::Result<()> {
    use pumpkin_scheduler::{RegionDomainId, RegionOwner, RegionRoute};
    use tokio::sync::oneshot;

    let driver = TestStore::with_policy(test_store(), ReentryPolicy::concurrent()).await;
    let handle = driver.handle();
    let (start_import, import) = oneshot::channel();
    let mut active_guest = Box::pin(driver.call_guest(move |_| {
        Box::pin(async move {
            import.await?;
            handle
                .run_with_accessor(|_| Box::pin(async { Ok(()) }))
                .await
        })
    }));
    assert!(futures::poll!(&mut active_guest).is_pending());

    let owner = RegionOwner::new(
        RegionRoute {
            id: RegionDomainId::new(9204),
            generation: 1,
        },
        (),
    );
    let session = owner.begin(owner.route()).await?;
    let order = Arc::new(AtomicUsize::new(0));
    let first = order.clone();
    let handle = driver.handle();
    let (queued, ready) = oneshot::channel();
    let (release, resume) = oneshot::channel();
    let worker = tokio::task::spawn_blocking(move || {
        session.context().execute(|| {
            let call = handle.call(move |_| first.fetch_add(1, Ordering::SeqCst));
            assert!(call.now_or_never().is_none());
            let _ = queued.send(());
            let _ = resume.blocking_recv();
        });
    });
    ready.await?;

    let second = order.clone();
    let mut call = Box::pin(driver.call(move |_| second.fetch_add(1, Ordering::SeqCst)));
    assert!(futures::poll!(&mut call).is_pending());
    let later = order.clone();
    let mut guest = Box::pin(
        driver.call_guest(move |_| Box::pin(async move { Ok(later.load(Ordering::SeqCst)) })),
    );
    assert!(futures::poll!(&mut guest).is_pending());
    driver.discard();
    timeout(Duration::from_secs(2), async {
        while driver.state() != DriverState::Draining {
            tokio::task::yield_now().await;
        }
        let _ = start_import.send(());
        active_guest.await
    })
    .await??;
    assert_eq!(order.load(Ordering::SeqCst), 0);
    assert!(futures::poll!(&mut guest).is_pending());
    let _ = release.send(());
    worker.await?;
    let mut join = driver.driver_join();
    timeout(Duration::from_secs(2), join.wait())
        .await?
        .expect("drain accepted calls");
    assert_eq!(call.await?, 1);
    assert_eq!(guest.await?, 2);
    Ok(())
}

#[allow(clippy::unwrap_used, clippy::panic)]
#[tokio::test]
async fn cancelled_store_and_accessor_calls_keep_their_region_until_completion() {
    use pumpkin_scheduler::{RegionContext, RegionDomainId, RegionOwner, RegionRoute};

    timeout(Duration::from_secs(5), async {
        let driver = TestStore::new(test_store()).await;
        let owner = RegionOwner::new(
            RegionRoute {
                id: RegionDomainId::new(9203),
                generation: 1,
            },
            0,
        );
        // The single-threaded driver cannot run the accepted call before we cancel.
        let session = owner.begin(owner.route()).await.unwrap();
        let callback = owner.clone();
        let mut call = Box::pin(session.context().scope(driver.call(move |_| {
            callback
                .step_in(&RegionContext::current().unwrap(), None, |state, _| {
                    *state += 1;
                })
                .unwrap();
        })));
        assert!(futures::poll!(&mut call).is_pending());
        drop(call);
        drop(session);
        let session = owner.begin(owner.route()).await.unwrap();
        assert_eq!(session.step(None, |state, _| *state).unwrap(), 1);

        let (release, resume) = tokio::sync::oneshot::channel();
        let callback = owner.clone();
        let handle = driver.handle();
        session
            .context()
            .scope(driver.call_guest(move |_| {
                Box::pin(async move {
                    let nested = handle.clone();
                    let mut call = Box::pin(handle.run_with_accessor(move |_| {
                        Box::pin(async move {
                            resume.await.unwrap();
                            nested
                                .in_active_context(async {
                                    callback
                                        .step_in(
                                            &RegionContext::current().unwrap(),
                                            None,
                                            |state, _| *state += 1,
                                        )
                                        .unwrap();
                                })
                                .await
                        })
                    }));
                    assert!(futures::poll!(&mut call).is_pending());
                    Ok(())
                })
            }))
            .await
            .unwrap();
        drop(session);
        let mut next = std::pin::pin!(owner.begin(owner.route()));
        assert!(futures::poll!(&mut next).is_pending());
        release.send(()).unwrap();
        let session = next.await.unwrap();
        assert_eq!(session.step(None, |state, _| *state).unwrap(), 2);
        driver
            .shutdown(|_| Box::pin(async { Ok(()) }))
            .await
            .unwrap();
    })
    .await
    .expect("cancelled calls did not release their region");
}

#[allow(clippy::unwrap_used, clippy::panic)]
#[tokio::test]
async fn concurrent_native_imports_keep_the_callers_region() {
    use pumpkin_scheduler::{RegionContext, RegionDomainId, RegionOwner, RegionRoute};

    timeout(Duration::from_secs(5), async {
        let driver = TestStore::with_policy(test_store(), ReentryPolicy::concurrent()).await;
        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        let calls = (1..=2).map(|id| {
            let driver = driver.clone();
            let barrier = barrier.clone();
            async move {
                let route = RegionRoute {
                    id: RegionDomainId::new(id),
                    generation: 1,
                };
                let owner = RegionOwner::new(route, ());
                let session = owner.begin(route).await.unwrap();
                let handle = driver.handle();
                let observed = session
                    .context()
                    .scope(driver.call_guest(move |mut guest| {
                        Box::pin(async move {
                            guest
                                .call_native_concurrent(move || {
                                    let host = handle.clone();
                                    handle.run_with_accessor_blocking(move |_| {
                                        Box::pin(async move {
                                            barrier.wait().await;
                                            let active = host
                                                .in_active_context(async {
                                                    RegionContext::current()
                                                        .map(|context| context.route())
                                                })
                                                .await?;
                                            barrier.wait().await;
                                            Ok(active)
                                        })
                                    })
                                })
                                .await
                        })
                    }))
                    .await
                    .unwrap();
                assert_eq!(observed, Some(route));
            }
        });
        futures::future::join_all(calls).await;
        driver
            .shutdown(|_| Box::pin(async { Ok(()) }))
            .await
            .unwrap();
    })
    .await
    .expect("native calls did not complete");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn detached_blocking_import_keeps_its_region_for_accessor_calls() -> wasmtime::Result<()> {
    use pumpkin_scheduler::{RegionContext, RegionDomainId, RegionOwner, RegionRoute};

    let driver = TestStore::new(test_store()).await;
    let route = RegionRoute {
        id: RegionDomainId::new(42),
        generation: 3,
    };
    let owner = RegionOwner::new(route, ());
    let session = owner.begin(route).await?;
    let handle = driver.handle();
    let (send, receive) = tokio::sync::oneshot::channel();
    session
        .context()
        .scope(driver.call_guest(move |_| {
            Box::pin(async move {
                let host = handle.clone();
                let import = handle.spawn_blocking_in_active_context(move || {
                    let observed = host.run_with_accessor_blocking(|_| {
                        Box::pin(async {
                            Ok(RegionContext::current().map(|region| region.route()))
                        })
                    });
                    let _ = send.send(observed);
                });
                // The guest holds the execution permit until this poll returns.
                assert!(futures::poll!(std::pin::pin!(import)).is_pending());
                Ok(())
            })
        }))
        .await?;
    drop(session);
    let observed = timeout(Duration::from_secs(5), receive).await??;
    assert_eq!(observed?, Some(route));
    driver.shutdown(|_| Box::pin(async { Ok(()) })).await
}

#[tokio::test]
async fn store_releases_the_region_before_waking_the_caller() -> wasmtime::Result<()> {
    use pumpkin_scheduler::{RegionContext, RegionDomainId, RegionOwner, RegionRoute};
    use std::task::{Context, Wake, Waker};

    struct OnReply(RegionContext, tokio::sync::mpsc::UnboundedSender<bool>);
    impl Wake for OnReply {
        fn wake(self: Arc<Self>) {
            let _ = self.1.send(self.0.retain().is_err());
        }
    }

    let driver = TestStore::new(test_store()).await;
    let route = RegionRoute {
        id: RegionDomainId::new(42),
        generation: 3,
    };
    let owner = RegionOwner::new(route, ());
    for accessor in [false, true] {
        let session = owner.begin(route).await?;
        let context = session.context();
        let (release, resume) = tokio::sync::oneshot::channel();
        let (reply, mut received) = tokio::sync::mpsc::unbounded_channel();
        let waker = Waker::from(Arc::new(OnReply(context.clone(), reply)));
        let handle = driver.handle();
        let submit = move || {
            let mut call = Box::pin(async move {
                if accessor {
                    handle
                        .run_with_accessor(move |_| {
                            Box::pin(async move {
                                assert_eq!(
                                    RegionContext::current().map(|c| c.route()),
                                    Some(route)
                                );
                                Ok(resume.await?)
                            })
                        })
                        .await
                } else {
                    handle.call(|_| ()).await
                }
            });
            assert!(
                call.as_mut()
                    .poll(&mut Context::from_waker(&waker))
                    .is_pending()
            );
            call
        };
        let call = if accessor {
            context
                .clone()
                .scope(driver.call_guest(move |_| Box::pin(async move { Ok(submit()) })))
                .await?
        } else {
            context.with(submit)
        };
        drop(session);
        assert!(context.retain().is_ok());
        if accessor {
            assert!(release.send(()).is_ok());
        }
        assert_eq!(
            timeout(Duration::from_secs(5), received.recv()).await?,
            Some(true)
        );
        call.await?;
    }
    driver.shutdown(|_| Box::pin(async { Ok(()) })).await
}
