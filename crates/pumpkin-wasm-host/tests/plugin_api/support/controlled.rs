use std::sync::{
    Arc,
    atomic::{AtomicU32, Ordering},
};
use tokio::sync::{Notify, oneshot};
use wasmtime::{
    Config, Engine, Store,
    component::{Accessor, Component, Func, Instance, Linker, Val, types::ComponentItem},
};

pub(crate) const METADATA_INSTANCE: &str = "pumpkin:plugin/metadata@0.2.0";
pub(crate) const GAMETEST_INSTANCE: &str = "pumpkin:plugin/gametest-callbacks@0.2.0";
pub(crate) const IPC_INSTANCE: &str = "pumpkin:plugin/ipc@0.2.0";
pub(crate) const SCHEDULER_INSTANCE: &str = "pumpkin:plugin/scheduler@0.2.0";

#[derive(Default)]
pub(crate) struct State {
    pub(crate) ids: std::sync::Mutex<std::collections::BTreeMap<&'static str, u32>>,
    pub(crate) calls: std::sync::Mutex<Vec<String>>,
    pub(crate) texts: std::sync::Mutex<Vec<String>>,
    pub(crate) custom_data: std::sync::Mutex<Option<Val>>,
    pub(crate) cancelled_tasks: AtomicU32,
    pub(crate) ender_chest_slots: std::sync::Mutex<Vec<(u8, bool)>>,
    // Notifies the test when the guest is waiting inside the host import.
    pub(crate) entered: Notify,
    // Lets the test decide when the host import can return.
    pub(crate) release: std::sync::Mutex<Option<oneshot::Receiver<()>>>,
}

pub(crate) fn engine() -> Engine {
    let mut config = Config::new();
    config.wasm_component_model(true);
    config.wasm_component_model_async(true);
    config.concurrency_support(true);
    Engine::new(&config).expect("failed to create the Wasmtime engine")
}

pub(crate) fn load(engine: &Engine) -> Component {
    Component::from_file(
        engine,
        super::component::fixture_path("sdk", "wasm32-wasip3"),
    )
    .expect("the built fixture is not a valid component")
}

pub(crate) fn instance_funcs(
    engine: &Engine,
    component: &Component,
    instance: &str,
    imports: bool,
) -> Vec<(String, bool)> {
    let ty = component.component_type();
    let mut items: Box<dyn Iterator<Item = (&str, ComponentItem)>> = if imports {
        Box::new(ty.imports(engine).map(|(name, item)| (name, item.ty)))
    } else {
        Box::new(ty.exports(engine).map(|(name, item)| (name, item.ty)))
    };
    let Some((_, ComponentItem::ComponentInstance(instance))) =
        items.find(|(name, _)| *name == instance)
    else {
        return Vec::new();
    };
    instance
        .exports(engine)
        .filter_map(|(name, item)| match item.ty {
            ComponentItem::ComponentFunc(func) => Some((name.to_string(), func.async_())),
            _ => None,
        })
        .collect()
}

pub(crate) fn is_async(funcs: &[(String, bool)], name: &str) -> bool {
    funcs
        .iter()
        .find(|(candidate, _)| candidate == name)
        .map(|(_, is_async)| *is_async)
        .expect("the function is missing from the component type")
}

pub(crate) async fn instantiate(
    engine: &Engine,
    component: &Component,
    state: State,
) -> (Store<Arc<State>>, Instance) {
    let state = Arc::new(state);
    let mut store = Store::new(engine, Arc::clone(&state));
    let mut linker = Linker::<Arc<State>>::new(engine);

    linker
        .instance(SCHEDULER_INSTANCE)
        .expect("failed to define the scheduler import instance")
        .func_wrap("cancel-task", |store, (_task,): (u32,)| {
            store.data().cancelled_tasks.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
        .expect("failed to define cancel-task");

    // Hold the host reply until the test releases it, forcing the guest to suspend and resume.
    linker
        .instance(IPC_INSTANCE)
        .expect("failed to define the ipc import instance")
        .func_wrap_concurrent(
            "send-ipc-message",
            |accessor: &Accessor<Arc<State>>, (recipient, mut message): (String, Vec<u8>)| {
                Box::pin(async move {
                    let state = accessor.with(|mut store| Arc::clone(store.data_mut()));
                    if recipient == "slow" {
                        let release = state
                            .release
                            .lock()
                            .expect("release lock was poisoned")
                            .take()
                            .expect("only one send should wait on the release");
                        state.entered.notify_one();
                        release.await.expect(
                            "the test dropped the release sender before the host import finished",
                        );
                    }
                    message.extend_from_slice(b"!");
                    Ok((Ok::<_, ()>(Ok::<_, String>(message)),))
                })
            },
        )
        .expect("failed to define send-ipc-message");

    // Recipe builders use HashMap; a deterministic WASI hash seed keeps the fixture reproducible.
    linker
        .instance("wasi:random/insecure-seed@0.3.0")
        .expect("WASI seed")
        .func_wrap("get-insecure-seed", |_, (): ()| Ok(((1u64, 2u64),)))
        .expect("hash seed");
    install_sdk_host(&mut linker);

    linker
        .define_unknown_imports_as_traps(component)
        .expect("failed to stub the remaining imports");
    let instance = linker
        .instantiate_async(&mut store, component)
        .await
        .expect("failed to instantiate the component");
    (store, instance)
}

pub(crate) fn export_func(store: &mut Store<Arc<State>>, instance: &Instance, name: &str) -> Func {
    instance
        .get_func(store, name)
        .expect("the export is missing from the component")
}

pub(crate) fn ipc_params(sender: &str, bytes: &[u8]) -> [Val; 2] {
    [
        Val::String(sender.into()),
        Val::List(bytes.iter().map(|byte| Val::U8(*byte)).collect()),
    ]
}

pub(crate) fn ipc_reply(result: &Val) -> Option<Vec<u8>> {
    let Val::Result(Ok(Some(reply))) = result else {
        return None;
    };
    let Val::List(bytes) = &**reply else {
        return None;
    };
    bytes
        .iter()
        .map(|byte| match byte {
            Val::U8(byte) => Some(*byte),
            _ => None,
        })
        .collect()
}
pub(crate) struct ContextResource;
pub(crate) struct ServerResource;
pub(crate) struct PlayerResource;
pub(crate) struct CommandResource;
pub(crate) struct NodeResource;
pub(crate) struct SenderResource;
pub(crate) struct ArgsResource;
pub(crate) struct EntityResource;
pub(crate) struct ChunkResource;
pub(crate) struct ItemResource;
pub(crate) struct TextResource;
pub(crate) struct RecipeResource;
pub(crate) struct EnchantmentResource;

#[expect(
    clippy::too_many_lines,
    reason = "fixture host definitions mirror the interfaces exercised by one component"
)]
fn install_sdk_host(linker: &mut Linker<Arc<State>>) {
    macro_rules! interface {
        ($name:literal, $($resource:literal => $ty:ty),* $(,)?) => {{
            let mut interface = linker.instance(concat!("pumpkin:plugin/", $name, "@0.2.0")).expect("interface");
            $(interface.resource($resource, wasmtime::component::ResourceType::host::<$ty>(), |_, _| Ok(())).expect("resource");)*
            interface
        }};
    }
    use wasmtime::component::Resource;
    let mut context = interface!("context", "context" => ContextResource);
    context
        .func_new(
            "[method]context.register-event",
            |mut store, _, params, _| {
                store
                    .data()
                    .calls
                    .lock()
                    .expect("calls")
                    .push("event".into());
                release_values(&mut store, params)
            },
        )
        .expect("context event registration");
    context
        .func_new_concurrent(
            "[method]context.register-command",
            |accessor, _, params, _| {
                Box::pin(
                    async move { accessor.with(|mut store| release_values(&mut store, params)) },
                )
            },
        )
        .expect("context command registration");
    context
        .func_wrap(
            "[method]context.get-server",
            |_, (_context,): (Resource<ContextResource>,)| {
                Ok((Resource::<ServerResource>::new_own(0),))
            },
        )
        .expect("context server");
    let mut command = interface!("command", "command" => CommandResource, "command-node" => NodeResource,
        "command-sender" => SenderResource, "consumed-args" => ArgsResource);
    command
        .func_wrap(
            "[constructor]command",
            |_, (_names, _description): (Vec<String>, String)| {
                Ok((Resource::<CommandResource>::new_own(0),))
            },
        )
        .expect("command constructor");
    command
        .func_wrap("[static]command-node.literal", |_, (_name,): (String,)| {
            Ok((Resource::<NodeResource>::new_own(0),))
        })
        .expect("literal node");
    for (name, key) in [
        ("[method]command.execute-with-handler-id", "command"),
        ("[method]command-node.suggest-with-handler-id", "suggestion"),
    ] {
        command
            .func_new(name, move |mut store, _, params, _| {
                let Val::U32(id) = params[1] else {
                    return Err(wasmtime::Error::msg("expected a handler id"));
                };
                store.data().ids.lock().expect("ids").insert(key, id);
                release_values(&mut store, params)
            })
            .expect("handler registration");
    }
    command
        .func_new("[method]command.then", |mut store, _, params, _| {
            release_values(&mut store, params)
        })
        .expect("command child");
    command
        .func_wrap_concurrent(
            "[method]command-sender.has-permission",
            |_, (_sender, permission): (Resource<SenderResource>, String)| {
                Box::pin(async move {
                    assert_eq!(permission, "fixture.ping");
                    Ok((true,))
                })
            },
        )
        .expect("command permission");
    let mut scheduler = linker.instance(SCHEDULER_INSTANCE).expect("scheduler");
    scheduler
        .func_wrap("schedule-delayed-task", |store, (id, delay): (u32, u64)| {
            assert_eq!(delay, 20);
            store.data().ids.lock().expect("ids").insert("task", id);
            Ok((400 + id,))
        })
        .expect("schedule task");
    scheduler
        .func_wrap(
            "schedule-repeating-task",
            |store, (id, delay, period): (u32, u64, u64)| {
                assert_eq!((delay, period), (20, 40));
                store
                    .data()
                    .ids
                    .lock()
                    .expect("ids")
                    .insert("repeating", id);
                Ok((400 + id,))
            },
        )
        .expect("schedule repeating task");
    let mut server = interface!("server", "server" => ServerResource);
    server
        .func_wrap(
            "[method]server.get-player-by-name",
            |_, (_server, name): (Resource<ServerResource>, String)| {
                assert_eq!(name, "fixture");
                Ok((Some(Resource::<PlayerResource>::new_own(0)),))
            },
        )
        .expect("fixture player");
    server
        .func_wrap_concurrent(
            "[method]server.broadcast-message",
            |accessor: &Accessor<Arc<State>>,
             (_server, message, _sender): (
                Resource<ServerResource>,
                Resource<TextResource>,
                Resource<TextResource>,
            )| {
                Box::pin(async move {
                    accessor.with(|mut store| {
                        let text = store
                            .data_mut()
                            .texts
                            .lock()
                            .expect("texts")
                            .get(message.rep() as usize)
                            .cloned()
                            .unwrap_or_default();
                        store.data_mut().calls.lock().expect("calls").push(text);
                    });
                    Ok(())
                })
            },
        )
        .expect("broadcast");
    server
        .func_wrap(
            "[method]server.get-recipe-manager",
            |_, (_server,): (Resource<ServerResource>,)| {
                Ok((Resource::<RecipeResource>::new_own(0),))
            },
        )
        .expect("recipe manager");
    server
        .func_wrap(
            "[method]server.get-enchantment-manager",
            |_, (_server,): (Resource<ServerResource>,)| {
                Ok((Resource::<EnchantmentResource>::new_own(0),))
            },
        )
        .expect("enchantment manager");
    let mut player = interface!("player", "player" => PlayerResource);
    player
        .func_wrap(
            "[method]player.get-item-cooldown",
            |_, (_player, item): (Resource<PlayerResource>, String)| {
                assert_eq!(item, "minecraft:diamond");
                Ok((Some(12i32),))
            },
        )
        .expect("get item cooldown");
    player
        .func_new_concurrent(
            "[method]player.set-ender-chest-item",
            |accessor, _, params, _| {
                Box::pin(async move {
                    let Val::U8(slot) = params[1] else {
                        return Err(wasmtime::Error::msg("expected an ender chest slot"));
                    };
                    accessor.with(|mut store| {
                        store
                            .data_mut()
                            .ender_chest_slots
                            .lock()
                            .expect("ender chest")
                            .push((slot, matches!(params[2], Val::Option(Some(_)))));
                        release_values(&mut store, params)
                    })
                })
            },
        )
        .expect("set ender chest item");
    let mut recipes = interface!("recipe", "recipe-manager" => RecipeResource);
    recipes
        .func_new_concurrent(
            "[method]recipe-manager.register-shaped",
            |accessor, _, params, _| {
                Box::pin(async move {
                    assert_eq!(params[1], Val::String("fixture:diamond".into()));
                    let Val::Record(fields) = &params[2] else {
                        return Err(wasmtime::Error::msg("expected a shaped recipe"));
                    };
                    assert_eq!(
                        fields
                            .iter()
                            .find(|(name, _)| name == "pattern")
                            .map(|(_, value)| value),
                        Some(&Val::List(vec![
                            Val::String("D".into()),
                            Val::String("D".into())
                        ]))
                    );
                    accessor.with(|mut store| {
                        store
                            .data_mut()
                            .calls
                            .lock()
                            .expect("calls")
                            .push("recipe".into());
                        release_values(&mut store, params)
                    })
                })
            },
        )
        .expect("register recipe");
    let mut enchantments = interface!("enchantments", "enchantment-manager" => EnchantmentResource);
    enchantments
        .func_new_concurrent(
            "[method]enchantment-manager.register-enchantment",
            |accessor, _, params, results| {
                Box::pin(async move {
                    accessor.with(|mut store| {
                        store
                            .data_mut()
                            .calls
                            .lock()
                            .expect("calls")
                            .push("enchantment".into());
                        release_values(&mut store, params)
                    })?;
                    results[0] = Val::Result(Ok(None));
                    Ok(())
                })
            },
        )
        .expect("register enchantment");
    let mut world =
        interface!("world", "entity" => EntityResource, "chunk-buffer" => ChunkResource);
    world
        .func_wrap(
            "[method]chunk-buffer.get-min-y",
            |_, (_chunk,): (Resource<ChunkResource>,)| Ok((-64i32,)),
        )
        .expect("min y");
    world
        .func_wrap(
            "[method]chunk-buffer.fill-layer",
            |store, (_chunk, y, block): (Resource<ChunkResource>, i32, u16)| {
                assert_eq!((y, block), (-64, 1));
                store
                    .data()
                    .calls
                    .lock()
                    .expect("calls")
                    .push("surface".into());
                Ok(())
            },
        )
        .expect("fill layer");
    let mut display = linker
        .instance("pumpkin:plugin/display@0.2.0")
        .expect("display");
    for name in [
        "[static]display-entity.from-entity",
        "[static]interaction-entity.from-entity",
    ] {
        display
            .func_new(name, |mut store, _, params, results| {
                results[0] = Val::Option(None);
                release_values(&mut store, params)
            })
            .expect("display cast");
    }
    let mut text = interface!("text", "text-component" => TextResource);
    text.func_wrap(
        "[static]text-component.text",
        |store: wasmtime::StoreContextMut<'_, Arc<State>>, (value,): (String,)| {
            let mut texts = store.data().texts.lock().expect("texts");
            let id = texts.len() as u32;
            texts.push(value);
            Ok((Resource::<TextResource>::new_own(id),))
        },
    )
    .expect("text constructor");
    let mut items = interface!("item-stack", "item-stack" => ItemResource);
    items
        .func_wrap(
            "[constructor]item-stack",
            |_, (key, count): (String, u8)| {
                assert_eq!((key.as_str(), count), ("minecraft:diamond", 2));
                Ok((Resource::<ItemResource>::new_own(0),))
            },
        )
        .expect("item constructor");
    items
        .func_wrap_concurrent(
            "[method]item-stack.get-registry-key",
            |_, (_item,): (Resource<ItemResource>,)| {
                Box::pin(async { Ok(("minecraft:diamond".to_string(),)) })
            },
        )
        .expect("item key");
    items
        .func_new_concurrent(
            "[method]item-stack.set-custom-data",
            |accessor, _, params, _| {
                Box::pin(async move {
                    accessor.with(|mut store| {
                        *store.data_mut().custom_data.lock().expect("custom data") =
                            Some(params[3].clone());
                        release_values(&mut store, params)
                    })
                })
            },
        )
        .expect("set data");
    items
        .func_new_concurrent(
            "[method]item-stack.get-custom-data",
            |accessor, _, params, results| {
                Box::pin(async move {
                    let data = accessor.with(|mut store| {
                        store
                            .data_mut()
                            .custom_data
                            .lock()
                            .expect("custom data")
                            .clone()
                    });
                    results[0] = Val::Option(data.map(Box::new));
                    accessor.with(|mut store| release_values(&mut store, params))
                })
            },
        )
        .expect("get data");
    let mut logging = linker
        .instance("pumpkin:plugin/logging@0.2.0")
        .expect("logging");
    logging
        .func_wrap("log-tracing", |store, (bytes,): (Vec<u8>,)| {
            assert!(!bytes.is_empty());
            store
                .data()
                .calls
                .lock()
                .expect("calls")
                .push("tracing".into());
            Ok(())
        })
        .expect("tracing");
}

pub(crate) fn owned<T: 'static>(accessor: &Accessor<Arc<State>>) -> Val {
    accessor.with(|mut store| {
        Val::Resource(
            wasmtime::component::ResourceAny::try_from_resource(
                wasmtime::component::Resource::<T>::new_own(0),
                &mut store,
            )
            .expect("host resource"),
        )
    })
}

// Converting the fixture's stateless host handles releases dynamic borrow-table entries.
fn release_values(
    store: &mut impl wasmtime::AsContextMut<Data = Arc<State>>,
    values: &[Val],
) -> wasmtime::Result<()> {
    for value in values {
        release_value(store, value)?;
    }
    Ok(())
}

fn release_value(
    store: &mut impl wasmtime::AsContextMut<Data = Arc<State>>,
    value: &Val,
) -> wasmtime::Result<()> {
    match value {
        Val::Resource(resource) => {
            macro_rules! release {
                ($($ty:ty),*) => { $(
                    if resource.ty() == wasmtime::component::ResourceType::host::<$ty>() {
                        let _resource = resource.try_into_resource::<$ty>(store)?;
                        return Ok(());
                    }
                )* };
            }
            release!(
                ContextResource,
                ServerResource,
                PlayerResource,
                CommandResource,
                NodeResource,
                SenderResource,
                ArgsResource,
                EntityResource,
                ChunkResource,
                ItemResource,
                TextResource,
                RecipeResource,
                EnchantmentResource
            );
            Err(wasmtime::Error::msg("unrecognized fixture resource"))
        }
        Val::List(values) | Val::Tuple(values) => release_values(store, values),
        Val::Record(fields) => {
            for (_, value) in fields {
                release_value(store, value)?;
            }
            Ok(())
        }
        Val::Option(Some(value))
        | Val::Variant(_, Some(value))
        | Val::Result(Ok(Some(value)) | Err(Some(value))) => release_value(store, value),
        _ => Ok(()),
    }
}

pub(crate) fn interface_func(
    store: &mut Store<Arc<State>>,
    instance: &Instance,
    interface: &str,
    name: &str,
) -> Func {
    let interface = instance
        .get_export_index(&mut *store, None, interface)
        .expect("interface export");
    let index = instance
        .get_export_index(&mut *store, Some(&interface), name)
        .expect("interface function");
    instance
        .get_func(&mut *store, index)
        .expect("interface function export")
}

pub(crate) fn registered(state: &State, key: &str) -> u32 {
    *state
        .ids
        .lock()
        .expect("ids")
        .get(key)
        .expect("registered id")
}

pub(crate) async fn loaded(case: &str) -> (Store<Arc<State>>, Instance) {
    let engine = engine();
    let component = load(&engine);
    let (mut store, instance) = instantiate(&engine, &component, State::default()).await;
    let init = export_func(&mut store, &instance, "init-plugin");
    let load = export_func(&mut store, &instance, "on-load");
    let ipc = export_func(&mut store, &instance, "handle-ipc-message");
    store
        .run_concurrent(async |accessor| {
            init.call_concurrent(accessor, &[], &mut [])
                .await
                .expect("init");
            let mut result = [Val::Bool(false)];
            load.call_concurrent(accessor, &[owned::<ContextResource>(accessor)], &mut result)
                .await
                .expect("load");
            assert!(matches!(&result[0], Val::Result(Ok(None))));
            if !case.is_empty() {
                ipc.call_concurrent(accessor, &ipc_params(case, b""), &mut result)
                    .await
                    .expect("API case");
                let expected = format!("{case} passed").into_bytes();
                assert_eq!(
                    ipc_reply(&result[0]).as_deref(),
                    Some(expected.as_slice()),
                    "{case}: {:?}",
                    result[0]
                );
            }
        })
        .await
        .expect("guest setup");
    (store, instance)
}

pub(crate) async fn exercise(case: &str) -> Arc<State> {
    let (store, _instance) = loaded(case).await;
    Arc::clone(store.data())
}
