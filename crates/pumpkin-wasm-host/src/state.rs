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

pub struct WasmCommand {
    pub names: Vec<String>,
    pub builder: pumpkin_core::command::argument_builder::CommandArgumentBuilder,
}

impl WasmCommand {
    #[must_use]
    pub fn new(names: Vec<String>, description: String) -> Self {
        let primary = names.first().cloned().unwrap_or_default();
        let builder = pumpkin_core::command::argument_builder::command(primary, description);
        Self { names, builder }
    }

    #[must_use]
    pub fn then(mut self, child: WasmCommandNode) -> Self {
        use pumpkin_core::command::argument_builder::ArgumentBuilder;
        self.builder = self.builder.then(child.into_detached_node());
        self
    }

    #[must_use]
    pub fn executes(
        mut self,
        executor: impl pumpkin_core::command::node::CommandExecutor + 'static,
    ) -> Self {
        use pumpkin_core::command::argument_builder::ArgumentBuilder;
        self.builder = self.builder.executes(executor);
        self
    }
}

pub enum WasmCommandNode {
    Literal(pumpkin_core::command::argument_builder::LiteralArgumentBuilder),
    Argument(pumpkin_core::command::argument_builder::RequiredArgumentBuilder),
}

impl WasmCommandNode {
    #[must_use]
    pub fn then(self, child: Self) -> Self {
        use pumpkin_core::command::argument_builder::ArgumentBuilder;
        match self {
            Self::Literal(b) => Self::Literal(b.then(child.into_detached_node())),
            Self::Argument(b) => Self::Argument(b.then(child.into_detached_node())),
        }
    }

    #[must_use]
    pub fn executes(
        self,
        executor: impl pumpkin_core::command::node::CommandExecutor + 'static,
    ) -> Self {
        use pumpkin_core::command::argument_builder::ArgumentBuilder;
        match self {
            Self::Literal(b) => Self::Literal(b.executes(executor)),
            Self::Argument(b) => Self::Argument(b.executes(executor)),
        }
    }

    #[must_use]
    pub fn suggests(
        self,
        provider: impl pumpkin_core::command::suggestion::provider::SuggestionProvider + 'static,
    ) -> Self {
        match self {
            Self::Literal(b) => Self::Literal(b),
            Self::Argument(b) => Self::Argument(b.suggests(provider)),
        }
    }

    #[must_use]
    pub fn into_detached_node(self) -> pumpkin_core::command::node::detached::DetachedNode {
        use pumpkin_core::command::argument_builder::ArgumentBuilder;
        match self {
            Self::Literal(b) => {
                pumpkin_core::command::node::detached::DetachedNode::Literal(b.build())
            }
            Self::Argument(b) => {
                pumpkin_core::command::node::detached::DetachedNode::Argument(b.build())
            }
        }
    }
}

pub use pumpkin_plugin_host::scoreboard::ScoreboardProvider;

pub use pumpkin_plugin_host::inventory::InventoryProvider;

#[derive(Clone)]
pub struct ContainerBlockEntity {
    pub provider: Arc<dyn pumpkin_core::block::entities::BlockEntity>,
    pub inventory: Arc<dyn pumpkin_inventory::Inventory>,
}

#[derive(Clone)]
pub struct ChunkBuffer {
    pub x: i32,
    pub z: i32,
    pub min_y: i32,
    pub height: u32,
    pub proto_chunk: Arc<std::sync::Mutex<pumpkin_world::ProtoChunk>>,
}

pub struct PluginHostState {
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

    pub(crate) fn add_many<T: FromResource>(
        &mut self,
        items: Vec<T::Internal>,
    ) -> wasmtime::Result<Vec<Resource<T>>> {
        let mut handles = Vec::with_capacity(items.len());
        for item in items {
            match self.add(item) {
                Ok(handle) => handles.push(handle),
                Err(error) => {
                    for handle in handles {
                        self.discard(handle);
                    }
                    return Err(error);
                }
            }
        }
        Ok(handles)
    }

    // Empty slots retain their indices. Ownership still transfers for the entire list.
    pub(crate) fn take_optional_many<T: FromResource>(
        &mut self,
        handles: Vec<Option<Resource<T>>>,
    ) -> wasmtime::Result<Vec<Option<T::Internal>>> {
        let mut handles = handles.into_iter();
        let result: wasmtime::Result<_> = handles
            .by_ref()
            .map(|handle| handle.map(|item| self.take(item)).transpose())
            .collect();
        if result.is_err() {
            for remaining in handles.flatten() {
                self.discard(remaining);
            }
        }
        result
    }

    pub(crate) fn add_optional_many<T: FromResource>(
        &mut self,
        items: Vec<Option<T::Internal>>,
    ) -> wasmtime::Result<Vec<Option<Resource<T>>>> {
        let mut handles = Vec::with_capacity(items.len());
        for item in items {
            match item.map(|item| self.add(item)).transpose() {
                Ok(handle) => handles.push(handle),
                Err(error) => {
                    for handle in handles.into_iter().flatten() {
                        self.discard(handle);
                    }
                    return Err(error);
                }
            }
        }
        Ok(handles)
    }

    pub(crate) fn take_many<T: FromResource>(
        &mut self,
        handles: Vec<Resource<T>>,
    ) -> wasmtime::Result<Vec<T::Internal>> {
        let mut handles = handles.into_iter();
        let mut items = Vec::with_capacity(handles.len());
        while let Some(handle) = handles.next() {
            match self.take(handle) {
                Ok(item) => items.push(item),
                Err(error) => {
                    for remaining in handles {
                        self.discard(remaining);
                    }
                    return Err(error);
                }
            }
        }
        Ok(items)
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

    pub(crate) fn map_optional<T, U: Into<Option<R>>, R>(
        &mut self,
        value: Option<T>,
        convert: impl FnOnce(&mut Self, T) -> wasmtime::Result<U>,
    ) -> wasmtime::Result<Option<R>> {
        value
            .map(|item| convert(self, item))
            .transpose()
            .map(|item| item.and_then(Into::into))
    }

    pub(crate) fn api_context(&self) -> pumpkin_plugin_host::HostContext<'_> {
        pumpkin_plugin_host::HostContext {
            server: self.server.as_ref(),
            name: self.name.as_deref(),
            plugin_context: None,
            task_owner: self
                .plugin
                .clone()
                .map(|plugin| plugin as Weak<dyn pumpkin_plugin_host::scheduler::TaskOwner>),
            permissions: &self.permissions,
        }
    }

    pub(crate) fn api_snapshot(&self) -> ApiSnapshot {
        ApiSnapshot {
            server: self.server.clone(),
            name: self.name.clone(),
            plugin_context: None,
            task_owner: self
                .plugin
                .clone()
                .map(|plugin| plugin as Weak<dyn pumpkin_plugin_host::scheduler::TaskOwner>),
            permissions: self.permissions.clone(),
        }
    }
}

pub(crate) struct ApiSnapshot {
    server: Option<Arc<Server>>,
    name: Option<String>,
    plugin_context: Option<Weak<pumpkin_core::plugin::Context>>,
    task_owner: Option<Weak<dyn pumpkin_plugin_host::scheduler::TaskOwner>>,
    permissions: Vec<String>,
}

impl ApiSnapshot {
    pub(crate) fn context(&self) -> pumpkin_plugin_host::HostContext<'_> {
        pumpkin_plugin_host::HostContext {
            server: self.server.as_ref(),
            name: self.name.as_deref(),
            plugin_context: self.plugin_context.as_ref(),
            task_owner: self.task_owner.clone(),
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
