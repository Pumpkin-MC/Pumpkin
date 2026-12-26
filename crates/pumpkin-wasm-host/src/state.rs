use std::{
    future::Future,
    sync::{Arc, Weak},
};

use wasmtime::component::{Resource, ResourceTable};
use wasmtime_wasi::{WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};
use wasmtime_wasi_http::{
    RequestOptions, WasiBody, WasiHttpCtx, WasiHttpCtxView, WasiHttpHooks, WasiHttpView,
};

use crate::plugin::WasmPlugin;
use pumpkin_core::server::Server;
use pumpkin_plugin_host::world_bulk::ChunkTickets;

pub use pumpkin_plugin_host::scoreboard::ScoreboardProvider;

pub use pumpkin_plugin_host::inventory::InventoryProvider;

pub struct PluginHostState {
    pub(crate) chunk_tickets: Arc<ChunkTickets>,
    pub wasi_ctx: WasiCtx,
    pub wasi_http_ctx: WasiHttpCtx,
    pub wasi_http_hooks: PluginHttpHooks,
    pub resource_table: ResourceTable,
    pub limits: wasmtime::StoreLimits,
    pub plugin: Option<Weak<WasmPlugin>>,
    pub server: Option<Arc<Server>>,
    pub permissions: Vec<String>,
    pub name: Option<String>,
    pub marketplace_metadata: Option<crate::signature::PumpkinMetadata>,
    /// Host filesystem data folder path for native WIT plugins (which do not run inside a WASI preopen).
    pub native_data_folder: Option<String>,
    /// Where the runtime caches compiled Wasm, for modules the plugin hands to the server.
    pub cache_dir: Option<std::path::PathBuf>,
}

impl Default for PluginHostState {
    fn default() -> Self {
        Self::new()
    }
}

impl PluginHostState {
    #[must_use]
    pub fn new() -> Self {
        let resource_table = ResourceTable::new();
        Self {
            wasi_ctx: WasiCtxBuilder::new()
                .inherit_stdout() // allow messages & errors to be printed
                .inherit_stderr() // before `on_load`, e.g. during metadata retrieval
                .build(),
            wasi_http_ctx: WasiHttpCtx::new(),
            wasi_http_hooks: PluginHttpHooks::new(),
            resource_table,
            chunk_tickets: Arc::default(),
            limits: wasmtime::StoreLimitsBuilder::new().build(),
            plugin: None,
            server: None,
            permissions: Vec::new(),
            name: None,
            marketplace_metadata: None,
            native_data_folder: None,
            cache_dir: None,
        }
    }

    /// get a **borrowed** (or **owned**) [`Resource`]'s value from the resource table
    pub fn get<T: FromResource>(&self, res: &Resource<T>) -> wasmtime::Result<&T::Internal> {
        Ok(self.resource_table.get(&Resource::new_borrow(res.rep()))?)
    }

    pub fn get_mut<T: FromResource>(
        &mut self,
        res: &Resource<T>,
    ) -> wasmtime::Result<&mut T::Internal> {
        Ok(self
            .resource_table
            .get_mut(&Resource::new_borrow(res.rep()))?)
    }

    /// always returns an owned [`Resource`]
    pub fn add<T: FromResource>(&mut self, item: T::Internal) -> wasmtime::Result<Resource<T>> {
        Ok(Resource::new_own(self.resource_table.push(item)?.rep()))
    }

    /// take the value of an **owned** [`Resource`] from the resource table
    #[expect(
        clippy::needless_pass_by_value,
        reason = "Our 'cloning' then deletion of the handle wouldn't be sound if it still exists"
    )]
    pub fn take<T: FromResource>(&mut self, res: Resource<T>) -> wasmtime::Result<T::Internal> {
        debug_assert!(res.owned());
        Ok(self.resource_table.delete(Resource::new_own(res.rep()))?)
    }

    /// requires an **owned** [`Resource`]
    pub fn drop<T: FromResource>(&mut self, res: Resource<T>) -> wasmtime::Result<()> {
        self.take(res)?;
        Ok(())
    }

    pub fn discard<T: FromResource>(&mut self, res: Resource<T>) {
        let _ = self.drop(res);
    }

    pub fn discard_to_be_removed<T: FromResource>(&mut self, res: &Resource<T>) {
        assert!(res.owned());
        let _ = self
            .resource_table
            .delete::<T::Internal>(Resource::new_own(res.rep()));
    }

    pub(crate) fn api_context(&self) -> pumpkin_plugin_host::HostContext<'_> {
        pumpkin_plugin_host::HostContext {
            chunk_tickets: &self.chunk_tickets,
            server: self.server.as_ref(),
            name: self.name.as_deref(),
            plugin_context: None,
            commands: self
                .plugin
                .clone()
                .map(|plugin| plugin as Weak<dyn pumpkin_plugin_host::command::CommandCallbacks>),
            task_owner: self
                .plugin
                .clone()
                .map(|plugin| plugin as Weak<dyn pumpkin_plugin_host::scheduler::TaskOwner>),
            goal_callbacks: self
                .plugin
                .clone()
                .map(|plugin| plugin as Weak<dyn pumpkin_plugin_host::world_mob::GoalCallbacks>),
            generators: self
                .plugin
                .clone()
                .map(|plugin| plugin as Weak<dyn pumpkin_plugin_host::world::GeneratorBackend>),
            cache_dir: self.cache_dir.as_deref(),
            permissions: &self.permissions,
        }
    }

    pub(crate) fn api_snapshot(&self) -> ApiSnapshot {
        ApiSnapshot {
            chunk_tickets: self.chunk_tickets.clone(),
            server: self.server.clone(),
            name: self.name.clone(),
            plugin_context: None,
            commands: self
                .plugin
                .clone()
                .map(|plugin| plugin as Weak<dyn pumpkin_plugin_host::command::CommandCallbacks>),
            task_owner: self
                .plugin
                .clone()
                .map(|plugin| plugin as Weak<dyn pumpkin_plugin_host::scheduler::TaskOwner>),
            goal_callbacks: self
                .plugin
                .clone()
                .map(|plugin| plugin as Weak<dyn pumpkin_plugin_host::world_mob::GoalCallbacks>),
            generators: self
                .plugin
                .clone()
                .map(|plugin| plugin as Weak<dyn pumpkin_plugin_host::world::GeneratorBackend>),
            cache_dir: self.cache_dir.clone(),
            permissions: self.permissions.clone(),
        }
    }
}

pub(crate) struct ApiSnapshot {
    chunk_tickets: Arc<ChunkTickets>,
    server: Option<Arc<Server>>,
    name: Option<String>,
    plugin_context: Option<Weak<pumpkin_core::plugin::Context>>,
    commands: Option<Weak<dyn pumpkin_plugin_host::command::CommandCallbacks>>,
    task_owner: Option<Weak<dyn pumpkin_plugin_host::scheduler::TaskOwner>>,
    goal_callbacks: Option<Weak<dyn pumpkin_plugin_host::world_mob::GoalCallbacks>>,
    generators: Option<Weak<dyn pumpkin_plugin_host::world::GeneratorBackend>>,
    cache_dir: Option<std::path::PathBuf>,
    permissions: Vec<String>,
}

impl ApiSnapshot {
    pub(crate) fn context(&self) -> pumpkin_plugin_host::HostContext<'_> {
        pumpkin_plugin_host::HostContext {
            chunk_tickets: &self.chunk_tickets,
            server: self.server.as_ref(),
            name: self.name.as_deref(),
            plugin_context: self.plugin_context.as_ref(),
            commands: self.commands.clone(),
            task_owner: self.task_owner.clone(),
            goal_callbacks: self.goal_callbacks.clone(),
            generators: self.generators.clone(),
            cache_dir: self.cache_dir.as_deref(),
            permissions: &self.permissions,
        }
    }
}

/// This trait could also be replaced with a bunch of `with: {}` definitions in the-
/// bindgen! macro. That would however enforce that said macro stays in this crate.
pub trait FromResource: Sized + 'static
where
    Resource<Self>: Send + Sync + 'static,
{
    type Internal: Send + Sync + 'static;
}

pub struct PluginHttpHooks {
    pub allow_outbound: bool,
}

impl PluginHttpHooks {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            allow_outbound: false,
        }
    }
}

impl Default for PluginHttpHooks {
    fn default() -> Self {
        Self::new()
    }
}

impl WasiHttpHooks for PluginHttpHooks {
    fn send_request(
        &mut self,
        request: hyper::Request<WasiBody>,
        options: Option<RequestOptions>,
        fut: Box<dyn Future<Output = wasmtime_wasi_http::Result<()>> + Send>,
    ) -> Box<
        dyn Future<
                Output = wasmtime_wasi_http::Result<(
                    hyper::Response<WasiBody>,
                    Box<dyn Future<Output = wasmtime_wasi_http::Result<()>> + Send>,
                )>,
            > + Send,
    > {
        if !self.allow_outbound {
            return Box::new(async { Err(wasmtime_wasi_http::Error::HttpRequestDenied) });
        }

        wasmtime_wasi_http::default_hooks().send_request(request, options, fut)
    }
}

impl WasiView for PluginHostState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi_ctx,
            table: &mut self.resource_table,
        }
    }
}

impl WasiHttpView for PluginHostState {
    fn http(&mut self) -> WasiHttpCtxView<'_> {
        WasiHttpCtxView {
            ctx: &mut self.wasi_http_ctx,
            table: &mut self.resource_table,
            hooks: &mut self.wasi_http_hooks,
        }
    }
}
