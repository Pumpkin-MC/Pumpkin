#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::{any::Any, fs, net::SocketAddr, path::Path, sync::Arc};
use wasmtime::{
    Cache, CacheConfig, Engine,
    component::{Component, Linker},
};
use wasmtime_wasi::{FsPerms, WasiCtxBuilder, sockets::SocketAddrUse};

use crate::{
    ApiVersion,
    concurrent_store::{self, LegacySyncReentry},
    plugin::{PluginInitError, WasmPlugin, scan_component_names},
    scheduler::TaskScheduler,
    signature,
    state::PluginHostState,
};
use pumpkin_core::plugin::{Context, PluginMetadata, cache::calculate_hash_for_bytes, permissions};
use pumpkin_plugin_runtime::RuntimeSpawner;

#[derive(Clone, Copy, Default)]
struct SocketPolicy {
    tcp_connect: bool,
    tcp_bind: bool,
    udp_send: bool,
    udp_receive: bool,
    udp_bind: bool,
    loopback_only: bool,
}

impl SocketPolicy {
    const fn allows(self, addr: SocketAddr, reason: SocketAddrUse) -> bool {
        // Wasmtime performs a wildcard bind before an outbound connect/send.
        // Permit only that precursor here; the later destination check still
        // enforces the actual protocol and loopback policy.
        let implicit_outbound_bind = addr.ip().is_unspecified()
            && addr.port() == 0
            && match reason {
                SocketAddrUse::TcpBind => self.tcp_connect,
                SocketAddrUse::UdpBind => self.udp_send,
                _ => false,
            };

        let operation_allowed = match reason {
            SocketAddrUse::TcpConnect => self.tcp_connect,
            SocketAddrUse::TcpBind => self.tcp_bind || implicit_outbound_bind,
            SocketAddrUse::TcpListen | SocketAddrUse::TcpAccept => self.tcp_bind,
            SocketAddrUse::UdpBind => self.udp_bind || implicit_outbound_bind,
            SocketAddrUse::UdpSend => self.udp_send,
            SocketAddrUse::UdpReceive => self.udp_receive,
        };

        operation_allowed
            && (!self.loopback_only || addr.ip().is_loopback() || implicit_outbound_bind)
    }
}

fn socket_policy_for_permissions(
    has_permission: impl Fn(&str) -> bool,
    loopback_only: bool,
) -> SocketPolicy {
    let network_outbound = has_permission(permissions::NETWORK_OUTBOUND);
    let tcp_allowed = has_permission(permissions::NETWORK_TCP);
    let udp_allowed = has_permission(permissions::NETWORK_UDP);
    let tcp_connect =
        tcp_allowed || network_outbound || has_permission(permissions::NETWORK_TCP_CONNECT);
    let tcp_bind = tcp_allowed || has_permission(permissions::NETWORK_TCP_BIND);
    let udp_connected =
        udp_allowed || network_outbound || has_permission(permissions::NETWORK_UDP_CONNECT);
    let udp_bind = udp_allowed || has_permission(permissions::NETWORK_UDP_BIND);
    let udp_send = udp_connected || has_permission(permissions::NETWORK_UDP_OUTGOING_DATAGRAM);
    let udp_receive = udp_connected || udp_bind;

    SocketPolicy {
        tcp_connect,
        tcp_bind,
        udp_send,
        udp_receive,
        udp_bind,
        loopback_only,
    }
}

/// Wasmtime only lets a host import call back into the guest of the store it is running on while
/// concurrency support is off, and only runs async components and WASI 0.3 while it is on.
pub struct PluginRuntime {
    engine: Engine,
    cache_dir: std::path::PathBuf,
    linker: wasmtime::component::Linker<PluginHostState>,
    legacy_sync_reentry: LegacySyncReentry,
    task_scheduler: Arc<TaskScheduler>,
    store_spawner: Arc<dyn RuntimeSpawner>,
}

impl PluginRuntime {
    pub fn new<P: AsRef<Path>>(
        path: P,
        legacy_sync_reentry: LegacySyncReentry,
        task_scheduler: Arc<TaskScheduler>,
        store_spawner: Arc<dyn RuntimeSpawner>,
    ) -> Result<Self, PluginInitError> {
        let mut path =
            std::path::absolute(path.as_ref()).map_err(PluginInitError::PathResolutionFailed)?;
        path.pop();
        path.push("cache");

        let engine = new_engine(&path)?;

        let linker = setup_linker(&engine).map_err(PluginInitError::LinkerSetupFailed)?;

        Ok(Self {
            engine,
            cache_dir: path,
            linker,
            legacy_sync_reentry,
            task_scheduler,
            store_spawner,
        })
    }

    pub async fn init_plugin(
        &self,
        path: &Path,
        wasm_bytes: &[u8],
        verify_signatures: bool,
    ) -> Result<(Arc<WasmPlugin>, PluginMetadata), PluginInitError> {
        let marketplace_metadata = maybe_verify_wasm_plugin(
            wasm_bytes,
            &path.to_string_lossy(),
            verify_signatures,
            |bytes, path_str| {
                let verification = signature::verify_wasm_plugin(bytes, path_str);
                (verification.is_signed && verification.is_valid)
                    .then_some(verification.metadata)
                    .flatten()
            },
        )
        .flatten();

        let stripped = signature::strip_pumpkin_sections(wasm_bytes);
        let wasm_bytes = stripped.as_deref().unwrap_or(wasm_bytes);

        let (package_version, api_version, binding_language) = inspect_plugin(wasm_bytes)?;
        let engine = &self.engine;
        let component = load_component(engine, wasm_bytes, &self.cache_dir)?;

        let (plugin_instance, store, metadata) = {
            let instance_pre = self
                .linker
                .instantiate_pre(&component)
                .map_err(PluginInitError::ApiMismatch)?;

            let (plugin, store, metadata) = crate::init_plugin(
                engine,
                &instance_pre,
                api_version,
                &self.legacy_sync_reentry,
                &self.cache_dir,
            )
            .await?;
            (
                Arc::new(plugin) as Arc<dyn Any + Send + Sync>,
                store,
                metadata,
            )
        };

        let store = concurrent_store::start_legacy_store(
            store,
            self.legacy_sync_reentry.clone(),
            Arc::clone(&self.store_spawner),
        )
        .await
        .map_err(PluginInitError::InstantiationFailed)?;
        let wasm_plugin = Arc::new(WasmPlugin {
            plugin_instance,
            api_version: package_version,
            binding_language,
            store,
            task_scheduler: Arc::clone(&self.task_scheduler),
        });
        let weak_plugin = Arc::downgrade(&wasm_plugin);
        wasm_plugin
            .store
            .call(move |state| {
                state.plugin = Some(weak_plugin);
                state.marketplace_metadata = marketplace_metadata;
            })
            .await
            .map_err(PluginInitError::InstantiationFailed)?;

        tracing::debug!(
            wasm_plugin_api = &wasm_plugin.api_version,
            wasm_plugin_language = wasm_plugin.binding_language.as_deref().unwrap_or("wasm"),
            wasm_plugin_policy = LegacySyncReentry::NAME,
            "Loaded Wasm plugin with synchronous compatibility policy"
        );

        Ok((wasm_plugin, metadata))
    }
}

/// Shared lightweight Wasmtime engine with concurrency support used purely to back
/// `Store<PluginHostState>` for native WIT plugins.
static NATIVE_CONCURRENT_ENGINE: std::sync::LazyLock<Result<Engine, String>> =
    std::sync::LazyLock::new(|| {
        let mut config = wasmtime::Config::new();
        config.wasm_component_model(true);
        config.wasm_component_model_async(true);
        config.concurrency_support(true);
        Engine::new(&config).map_err(|error| error.to_string())
    });

struct StoreHandleConcurrentRunner(
    pumpkin_plugin_runtime::StoreHandle<PluginHostState, LegacySyncReentry>,
);

impl pumpkin_native_wit::ConcurrentStoreRunner<PluginHostState> for StoreHandleConcurrentRunner {
    fn run_with_accessor(
        &self,
        op: pumpkin_native_wit::BoxedAccessorOp<PluginHostState>,
    ) -> wasmtime::Result<Box<dyn Any + Send>> {
        self.0
            .run_with_accessor_blocking(move |accessor| op(accessor))
    }
}

/// Loads and initializes a native (`cdylib`) WIT plugin into the shared `WasmPlugin` runtime.
pub async fn init_native_plugin<P: AsRef<Path>>(
    path: P,
    legacy_sync_reentry: &LegacySyncReentry,
    task_scheduler: Arc<TaskScheduler>,
    store_spawner: Arc<dyn RuntimeSpawner>,
) -> Result<(Arc<WasmPlugin>, PluginMetadata), PluginInitError> {
    let path = path.as_ref();
    let Some(package_version) = pumpkin_native_wit::detect_native_wit_world_version(path) else {
        return Err(PluginInitError::UnsupportedApiVersion(
            "missing native WIT world metadata; native WIT requires 0.2.x or 0.3.x".to_string(),
        ));
    };
    let Some(version) = ApiVersion::from_package_version(&package_version) else {
        return Err(PluginInitError::UnsupportedApiVersion(package_version));
    };

    let (wasm_plugin, metadata) = {
        let engine = NATIVE_CONCURRENT_ENGINE.as_ref().map_err(|error| {
            PluginInitError::InstantiationFailed(wasmtime::Error::msg(format!(
                "failed to construct concurrent Wasmtime engine for native WIT: {error}"
            )))
        })?;
        let (plugin, store) = crate::load_native_plugin(engine, path, version)?;
        let plugin = Arc::new(plugin);

        let store =
            concurrent_store::start_legacy_store(store, legacy_sync_reentry.clone(), store_spawner)
                .await
                .map_err(PluginInitError::InstantiationFailed)?;

        plugin.attach_concurrent_store(Arc::new(StoreHandleConcurrentRunner(store.handle())));

        let wasm_plugin = Arc::new(WasmPlugin {
            plugin_instance: Arc::clone(&plugin) as Arc<dyn Any + Send + Sync>,
            api_version: package_version,
            binding_language: Some("native-wit".to_string()),
            store,
            task_scheduler,
        });
        let weak_plugin = Arc::downgrade(&wasm_plugin);
        wasm_plugin
            .store
            .call(move |state| {
                state.plugin = Some(weak_plugin);
            })
            .await
            .map_err(PluginInitError::InstantiationFailed)?;

        let plugin_init = Arc::clone(&plugin);
        wasm_plugin
            .store
            .call_guest(move |mut guest| {
                Box::pin(async move { plugin_init.call_init_plugin(&mut guest).await })
            })
            .await
            .map_err(PluginInitError::CallInitPluginFailed)?;

        let plugin_meta = Arc::clone(&plugin);
        let metadata = wasm_plugin
            .store
            .call_guest(move |mut guest| {
                Box::pin(async move { plugin_meta.call_get_metadata(&mut guest, None).await })
            })
            .await
            .map_err(PluginInitError::CallGetMetadataFailed)?;

        let perms = metadata.permissions.clone();
        wasm_plugin
            .store
            .call(move |state| {
                state.permissions = perms;
            })
            .await
            .map_err(PluginInitError::InstantiationFailed)?;

        (wasm_plugin, metadata)
    };

    tracing::debug!(
        wasm_plugin_api = &wasm_plugin.api_version,
        wasm_plugin_language = "native-wit",
        wasm_plugin_policy = LegacySyncReentry::NAME,
        "Loaded native WIT plugin"
    );

    Ok((wasm_plugin, metadata))
}

/// Returns the shared native library handle if `plugin` was loaded through the native WIT host.
#[cfg(target_os = "windows")]
#[must_use]
pub fn native_library(plugin: &WasmPlugin) -> Option<Arc<pumpkin_native_wit::libloading::Library>> {
    plugin.instance::<crate::Plugin>().native_library()
}

fn maybe_verify_wasm_plugin<T, F>(
    wasm_bytes: &[u8],
    path_str: &str,
    verify_signatures: bool,
    verify: F,
) -> Option<T>
where
    F: FnOnce(&[u8], &str) -> T,
{
    verify_signatures.then(|| verify(wasm_bytes, path_str))
}

/// Reads the plugin's package version, the API version it belongs to and the detected binding
/// language from its bytes, before choosing the engine to compile it on.
fn inspect_plugin(
    wasm_bytes: &[u8],
) -> Result<(String, ApiVersion, Option<String>), PluginInitError> {
    let names = scan_component_names(wasm_bytes)?;
    let Some(package_version) = names.metadata_version else {
        return Err(PluginInitError::UnknownApiVersion());
    };
    let Some(api_version) = ApiVersion::from_package_version(&package_version) else {
        return Err(PluginInitError::UnsupportedApiVersion(package_version));
    };
    Ok((package_version, api_version, names.binding_language))
}

#[cfg(test)]
fn plugin_api_version(wasm_bytes: &[u8]) -> Result<String, PluginInitError> {
    inspect_plugin(wasm_bytes).map(|(package_version, ..)| package_version)
}

/// Builds the engine with component concurrency enabled.
fn new_engine(cache_dir: &Path) -> Result<Engine, PluginInitError> {
    let mut config = wasmtime::Config::new();
    config.wasm_component_model(true);
    config.wasm_component_model_async(true);
    config.wasm_component_model_async_stackful(true);
    config.concurrency_support(true);

    let mut cache_config = CacheConfig::new();
    cache_config.with_directory(cache_dir);
    let cache = Cache::new(cache_config).map_err(PluginInitError::CacheCreationFailed)?;
    config.cache(Some(cache));

    config.gc_support(true);
    config.wasm_gc(true);
    config.wasm_exceptions(true);
    config.wasm_function_references(true);

    Engine::new(&config).map_err(PluginInitError::EngineCreationFailed)
}

fn setup_linker(engine: &Engine) -> wasmtime::Result<Linker<PluginHostState>> {
    let mut linker = Linker::<PluginHostState>::new(engine);
    wasmtime_wasi::p3::add_to_linker(&mut linker)?;
    wasmtime_wasi_http::p3::add_to_linker(&mut linker)?;
    crate::add_to_linker(&mut linker)?;
    Ok(linker)
}

fn load_component(
    engine: &Engine,
    wasm_bytes: &[u8],
    cache_dir: &Path,
) -> Result<Component, PluginInitError> {
    let hash = calculate_hash_for_bytes(wasm_bytes);
    let cache_name = format!("{hash}-{}.cwasm", env!("CARGO_PKG_VERSION"));
    let cache_path = cache_dir.join(cache_name);

    if cache_path.exists() {
        // SAFETY: Cache file was generated by Wasmtime for this exact WASM binary hash and package version.
        match unsafe { Component::deserialize_file(engine, &cache_path) } {
            Ok(component) => return Ok(component),
            Err(_) => {
                let _ = fs::remove_file(&cache_path);
            }
        }
    }

    let component =
        Component::new(engine, wasm_bytes).map_err(PluginInitError::ComponentNewFailed)?;
    fs::write(
        &cache_path,
        component
            .serialize()
            .map_err(PluginInitError::ComponentCacheSerializeFailed)?,
    )
    .map_err(PluginInitError::ComponentCacheWriteFailed)?;
    Ok(component)
}

pub fn guest_exports<T: 'static>(instance: &Arc<dyn Any + Send + Sync>) -> wasmtime::Result<&T> {
    instance
        .downcast_ref()
        .ok_or_else(|| wasmtime::Error::msg("Plugin exports do not match its API version"))
}

#[allow(clippy::too_many_lines)]
pub async fn on_load(
    wasm_plugin: &WasmPlugin,
    context: Arc<Context>,
) -> Result<Result<(), String>, wasmtime::Error> {
    let mut builder = WasiCtxBuilder::new();

    builder.inherit_stdout();
    builder.inherit_stderr();

    let metadata = context.get_metadata();
    let plugin_config = &context.server.advanced_config.plugins;
    let plugin_override = plugin_config.overrides.get(&metadata.name);

    let is_blocked = |p: &str| {
        plugin_config.blocked_permissions.iter().any(|b| b == p)
            || plugin_override.is_some_and(|o| o.blocked_permissions.iter().any(|b| b == p))
    };

    let filtered_permissions: Vec<String> = metadata
        .permissions
        .iter()
        .filter(|p| !is_blocked(p))
        .cloned()
        .collect();

    let has_permission = |p: &str| filtered_permissions.iter().any(|perm| perm == p);

    if has_permission(permissions::NETWORK_DNS) {
        builder.allow_ip_name_lookup(true);
    }

    let loopback_only = plugin_override
        .and_then(|o| o.loopback_only)
        .unwrap_or(plugin_config.loopback_only)
        || has_permission(permissions::NETWORK_LOOPBACK);

    let socket_policy = socket_policy_for_permissions(has_permission, loopback_only);

    builder.allow_tcp(socket_policy.tcp_connect || socket_policy.tcp_bind);
    builder
        .allow_udp(socket_policy.udp_send || socket_policy.udp_receive || socket_policy.udp_bind);
    builder.socket_addr_check(move |addr, reason| {
        Box::pin(async move { socket_policy.allows(addr, reason) })
    });

    let allow_http_outbound = has_permission(permissions::HTTP_OUTBOUND);

    // --- System Permissions & Environment Variables ---

    // Environment Variables
    if plugin_config.inherit_env || has_permission(permissions::SYS_ENV) {
        builder.inherit_env();
    } else {
        for (key, value) in std::env::vars() {
            let perm = format!("{}{}", permissions::SYS_ENV_PREFIX, key);
            if has_permission(&perm) {
                builder.env(key, value);
            }
        }
    }

    // Injected environment variables from plugin override
    if let Some(plugin_override) = plugin_override {
        for (key, value) in &plugin_override.environment {
            builder.env(key, value);
        }
    }

    let is_native = guest_exports::<crate::Plugin>(&wasm_plugin.plugin_instance)
        .is_ok_and(crate::Plugin::is_native);

    let native_data_folder = if is_native {
        let data_folder = context.get_data_folder();
        if let Err(error) = fs::create_dir_all(&data_folder) {
            tracing::warn!(
                %error,
                path = %data_folder.display(),
                "Failed to create native WIT plugin data folder"
            );
        }
        Some(data_folder.to_string_lossy().into_owned())
    } else {
        let may_write_data = has_permission(permissions::FS_WRITE_DATA);
        let may_read_data = has_permission(permissions::FS_READ_DATA);
        if may_read_data || may_write_data {
            builder.preopened_dir(
                context.get_data_folder(),
                "data",
                if may_write_data {
                    FsPerms::ReadWrite
                } else {
                    FsPerms::ReadOnly
                },
            )?;
        }
        None
    };

    let max_memory_mb = plugin_override
        .and_then(|o| o.max_memory_mb)
        .or(plugin_config.max_memory_mb);
    let wasi_ctx = builder.build();
    let server = context.server.clone();
    let name = metadata.name.clone();

    let plugin_instance = wasm_plugin.plugin_instance.clone();
    wasm_plugin
        .store
        .call_guest(move |mut guest| {
            Box::pin(async move {
                guest.with(|mut store| {
                    if let Some(mb) = max_memory_mb {
                        let limit_bytes = (mb as usize).saturating_mul(1024 * 1024);
                        store.data_mut().limits = wasmtime::StoreLimitsBuilder::new()
                            .memory_size(limit_bytes)
                            .build();
                    }

                    store.data_mut().permissions = filtered_permissions;
                    store.data_mut().wasi_ctx = wasi_ctx;
                    store.data_mut().wasi_http_hooks.allow_outbound = allow_http_outbound;
                    store.data_mut().server = Some(server);
                    store.data_mut().name = Some(name);
                    store.data_mut().native_data_folder = native_data_folder;
                });

                let plugin = guest_exports::<crate::Plugin>(&plugin_instance)?;
                let context_res = guest.with(|mut store| store.data_mut().add(context))?;

                plugin.call_on_load(&mut guest, None, context_res).await
            })
        })
        .await
}

/// Loads `instance`, a plugin one of `parent`'s loaders loaded. It runs in `parent`'s store,
/// whose WASI setup and permissions stay the parent's.
pub async fn on_load_child(
    parent: &WasmPlugin,
    instance: crate::PluginInstance,
    context: Arc<Context>,
) -> Result<Result<(), String>, wasmtime::Error> {
    let plugin_instance = parent.plugin_instance.clone();
    parent
        .store
        .call_guest(move |mut guest| {
            Box::pin(async move {
                let plugin = guest_exports::<crate::Plugin>(&plugin_instance)?;
                let context_res = guest.with(|mut store| store.data_mut().add(context))?;
                plugin
                    .call_on_load(&mut guest, Some(instance), context_res)
                    .await
            })
        })
        .await
}

/// Unloads `instance`, see [`on_load_child`]. The store keeps running for `parent`.
pub async fn on_unload_child(
    parent: &WasmPlugin,
    instance: crate::PluginInstance,
    context: Arc<Context>,
) -> Result<Result<(), String>, wasmtime::Error> {
    let plugin_instance = parent.plugin_instance.clone();
    parent
        .store
        .call_guest(move |mut guest| {
            Box::pin(async move {
                let plugin = guest_exports::<crate::Plugin>(&plugin_instance)?;
                let (context_res, context_rep) = guest.with(|mut store| {
                    let resource = store.data_mut().add(context)?;
                    let rep = resource.rep();
                    Ok::<_, wasmtime::Error>((resource, rep))
                })?;
                let result = plugin
                    .call_on_unload(&mut guest, Some(instance), context_res)
                    .await;
                guest.with(|mut store| {
                    let _ = store.data_mut().resource_table.delete::<Arc<Context>>(
                        wasmtime::component::Resource::new_own(context_rep),
                    );
                });
                result
            })
        })
        .await
}

pub async fn on_unload(
    wasm_plugin: &WasmPlugin,
    context: Arc<Context>,
) -> Result<Result<(), String>, wasmtime::Error> {
    let loaded_plugin = wasm_plugin
        .store
        .call(|state| state.plugin.as_ref().and_then(std::sync::Weak::upgrade))
        .await?;

    if let Some(plugin) = loaded_plugin {
        plugin.task_scheduler.disable_plugin(&plugin);
    }

    let plugin_instance = wasm_plugin.plugin_instance.clone();
    wasm_plugin
        .store
        .shutdown(move |mut guest| {
            Box::pin(async move {
                let plugin = guest_exports::<crate::Plugin>(&plugin_instance)?;
                let (context_res, context_rep) = guest.with(|mut store| {
                    let resource = store.data_mut().add(context)?;
                    let rep = resource.rep();
                    Ok::<_, wasmtime::Error>((resource, rep))
                })?;

                let result = plugin.call_on_unload(&mut guest, None, context_res).await;

                guest.with(|mut store| {
                    let _ = store.data_mut().resource_table.delete::<Arc<Context>>(
                        wasmtime::component::Resource::new_own(context_rep),
                    );
                });

                result
            })
        })
        .await
}

pub async fn handle_ipc_message(
    wasm_plugin: &WasmPlugin,
    instance: Option<crate::PluginInstance>,
    sender: &str,
    message: &[u8],
) -> Result<Result<Vec<u8>, String>, wasmtime::Error> {
    let sender = sender.to_owned();
    let message = message.to_owned();
    let plugin_instance = wasm_plugin.plugin_instance.clone();

    wasm_plugin
        .store
        .call_guest(move |mut context| {
            Box::pin(async move {
                let plugin = guest_exports::<crate::Plugin>(&plugin_instance)?;
                plugin
                    .call_handle_ipc_message(&mut context, instance, sender, message)
                    .await
            })
        })
        .await
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

    use wasmtime_wasi::sockets::SocketAddrUse;

    use wasm_encoder::{ComponentBuilder, ComponentExportKind, ComponentTypeRef, InstanceType};

    use super::{
        PluginInitError, SocketPolicy, permissions, plugin_api_version,
        socket_policy_for_permissions,
    };

    const PORT: u16 = 25_565;

    /// A component that imports each named instance and, when `metadata` is set, exports
    /// `pumpkin:plugin/metadata@<metadata>`.
    fn component(metadata: Option<&str>, imports: &[&str]) -> Vec<u8> {
        let mut component = ComponentBuilder::default();
        let mut first = None;
        for name in imports {
            let ty = component.type_instance(None, &InstanceType::new());
            let index = component.import(*name, ComponentTypeRef::Instance(ty));
            first.get_or_insert(index);
        }
        if let Some(version) = metadata {
            let instance = first.unwrap_or_else(|| {
                let ty = component.type_instance(None, &InstanceType::new());
                component.import("unused:dep/dep@0.0.1", ComponentTypeRef::Instance(ty))
            });
            component.export(
                format!("pumpkin:plugin/metadata@{version}"),
                ComponentExportKind::Instance,
                instance,
                None,
            );
        }
        component.finish()
    }

    #[test]
    fn accepts_the_current_plugin_api_version() {
        let version = "0.3.0";
        assert!(matches!(
            plugin_api_version(&component(Some(version), &[])),
            Ok(detected) if detected == version
        ));
    }

    #[test]
    fn components_without_a_usable_metadata_export_are_rejected() {
        assert!(matches!(
            plugin_api_version(&component(None, &["wasi:random/random@0.2.6"])),
            Err(PluginInitError::UnknownApiVersion())
        ));
        assert!(matches!(
            plugin_api_version(&component(Some("9.0.0"), &[])),
            Err(PluginInitError::UnsupportedApiVersion(version)) if version == "9.0.0"
        ));
    }

    fn addr(ip: IpAddr) -> SocketAddr {
        SocketAddr::new(ip, PORT)
    }

    fn implicit_addr(ip: IpAddr) -> SocketAddr {
        SocketAddr::new(ip, 0)
    }

    #[test]
    fn tcp_connect_allows_implicit_bind_but_not_listen() {
        let unrestricted = SocketPolicy {
            tcp_connect: true,
            ..SocketPolicy::default()
        };
        let loopback = SocketPolicy {
            loopback_only: true,
            ..unrestricted
        };
        let wildcard_v4 = implicit_addr(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
        let wildcard_v6 = implicit_addr(IpAddr::V6(Ipv6Addr::UNSPECIFIED));
        let explicit_wildcard = addr(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
        let loopback_v4 = addr(IpAddr::V4(Ipv4Addr::LOCALHOST));
        let public = addr(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1)));

        assert!(unrestricted.allows(wildcard_v4, SocketAddrUse::TcpBind));
        assert!(unrestricted.allows(wildcard_v6, SocketAddrUse::TcpBind));
        assert!(!unrestricted.allows(explicit_wildcard, SocketAddrUse::TcpBind));
        assert!(unrestricted.allows(public, SocketAddrUse::TcpConnect));
        assert!(!unrestricted.allows(wildcard_v4, SocketAddrUse::TcpListen));
        assert!(!unrestricted.allows(wildcard_v4, SocketAddrUse::TcpAccept));

        assert!(loopback.allows(wildcard_v4, SocketAddrUse::TcpBind));
        assert!(loopback.allows(loopback_v4, SocketAddrUse::TcpConnect));
        assert!(!loopback.allows(public, SocketAddrUse::TcpConnect));
        assert!(!loopback.allows(wildcard_v4, SocketAddrUse::TcpListen));
    }

    #[test]
    fn udp_send_allows_implicit_bind_but_not_receive() {
        let unrestricted = SocketPolicy {
            udp_send: true,
            ..SocketPolicy::default()
        };
        let loopback = SocketPolicy {
            loopback_only: true,
            ..unrestricted
        };
        let wildcard = implicit_addr(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
        let explicit_wildcard = addr(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
        let loopback_addr = addr(IpAddr::V4(Ipv4Addr::LOCALHOST));
        let public = addr(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1)));

        assert!(unrestricted.allows(wildcard, SocketAddrUse::UdpBind));
        assert!(!unrestricted.allows(explicit_wildcard, SocketAddrUse::UdpBind));
        assert!(unrestricted.allows(public, SocketAddrUse::UdpSend));
        assert!(!unrestricted.allows(public, SocketAddrUse::UdpReceive));

        assert!(loopback.allows(wildcard, SocketAddrUse::UdpBind));
        assert!(loopback.allows(loopback_addr, SocketAddrUse::UdpSend));
        assert!(!loopback.allows(public, SocketAddrUse::UdpSend));
    }

    #[test]
    fn network_outbound_supports_udp_replies_without_granting_explicit_bind() {
        let outbound = socket_policy_for_permissions(
            |permission| permission == permissions::NETWORK_OUTBOUND,
            false,
        );
        let outgoing_datagram = socket_policy_for_permissions(
            |permission| permission == permissions::NETWORK_UDP_OUTGOING_DATAGRAM,
            false,
        );
        let wildcard = implicit_addr(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
        let explicit_wildcard = addr(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
        let public = addr(IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1)));

        assert!(outbound.allows(public, SocketAddrUse::TcpConnect));
        assert!(outbound.allows(public, SocketAddrUse::UdpSend));
        assert!(outbound.allows(public, SocketAddrUse::UdpReceive));
        assert!(outbound.allows(wildcard, SocketAddrUse::TcpBind));
        assert!(outbound.allows(wildcard, SocketAddrUse::UdpBind));
        assert!(!outbound.allows(explicit_wildcard, SocketAddrUse::TcpBind));
        assert!(!outbound.allows(explicit_wildcard, SocketAddrUse::UdpBind));

        assert!(outgoing_datagram.allows(public, SocketAddrUse::UdpSend));
        assert!(!outgoing_datagram.allows(public, SocketAddrUse::UdpReceive));
    }

    #[test]
    fn bind_only_permissions_do_not_grant_outbound_access() {
        let bind_only = SocketPolicy {
            tcp_bind: true,
            udp_bind: true,
            udp_receive: true,
            ..SocketPolicy::default()
        };
        let loopback_bind_only = SocketPolicy {
            loopback_only: true,
            ..bind_only
        };
        let wildcard = addr(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
        let loopback = addr(IpAddr::V4(Ipv4Addr::LOCALHOST));

        assert!(bind_only.allows(wildcard, SocketAddrUse::TcpBind));
        assert!(bind_only.allows(wildcard, SocketAddrUse::TcpListen));
        assert!(!bind_only.allows(loopback, SocketAddrUse::TcpConnect));
        assert!(bind_only.allows(wildcard, SocketAddrUse::UdpBind));
        assert!(bind_only.allows(loopback, SocketAddrUse::UdpReceive));
        assert!(!bind_only.allows(loopback, SocketAddrUse::UdpSend));

        assert!(!loopback_bind_only.allows(wildcard, SocketAddrUse::TcpBind));
        assert!(loopback_bind_only.allows(loopback, SocketAddrUse::TcpBind));
        assert!(!loopback_bind_only.allows(wildcard, SocketAddrUse::UdpBind));
        assert!(loopback_bind_only.allows(loopback, SocketAddrUse::UdpBind));
    }

    #[test]
    fn empty_socket_policy_denies_every_operation() {
        let policy = SocketPolicy::default();
        let address = addr(IpAddr::V4(Ipv4Addr::LOCALHOST));
        for reason in [
            SocketAddrUse::TcpConnect,
            SocketAddrUse::TcpBind,
            SocketAddrUse::TcpListen,
            SocketAddrUse::TcpAccept,
            SocketAddrUse::UdpBind,
            SocketAddrUse::UdpSend,
            SocketAddrUse::UdpReceive,
        ] {
            assert!(!policy.allows(address, reason));
        }
    }
}
