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
use pumpkin_core::{entity::player::Player, server::Server, world::World};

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

#[derive(Clone)]
pub enum ScoreboardProvider {
    World(Arc<World>),
    Player(Arc<Player>),
}

#[derive(Clone)]
pub enum InventoryProvider {
    Generic(Arc<dyn pumpkin_inventory::Inventory>),
    Plugin(Arc<dyn pumpkin_inventory::Inventory>),
    PlayerMain(Arc<Player>),
    PlayerEnderChest(Arc<Player>),
}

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
    resource_owners: std::collections::HashMap<u32, crate::ownership::ResourceOwner>,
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
            resource_owners: std::collections::HashMap::new(),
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

    pub(crate) fn active_region_context(&self) -> Option<pumpkin_scheduler::RegionContext> {
        if !self.regional() {
            return None;
        }
        self.plugin
            .as_ref()
            .and_then(Weak::upgrade)
            .and_then(|plugin| plugin.store.active_region_context())
            .or_else(pumpkin_scheduler::RegionContext::current)
    }

    pub(crate) fn resource_owner<T: FromResource>(
        &self,
        resource: &Resource<T>,
    ) -> wasmtime::Result<Option<crate::ownership::ResourceOwner>> {
        if !self
            .server
            .as_ref()
            .is_some_and(|server| server.advanced_config.world.region_tick_scheduler)
        {
            return Ok(None);
        }
        let item = self
            .resource_table
            .get(&Resource::<T::Internal>::new_borrow(resource.rep()))?;
        Ok(self
            .resource_owners
            .get(&resource.rep())
            .cloned()
            .or_else(|| T::owner(item)))
    }

    pub(crate) fn owner_block_update(
        &self,
        world: &Resource<crate::pumpkin::plugin::world::World>,
        pos: pumpkin_util::math::position::BlockPos,
    ) -> wasmtime::Result<Option<crate::ownership::ResourceOwner>> {
        self.regional()
            .then(|| {
                self.get_unchecked(world)
                    .map(|world| crate::ownership::ResourceOwner::block_update(world, pos))
            })
            .transpose()
    }

    pub(crate) fn owner_at(
        &self,
        world: &Resource<crate::pumpkin::plugin::world::World>,
        pos: pumpkin_util::math::position::BlockPos,
    ) -> wasmtime::Result<Option<crate::ownership::ResourceOwner>> {
        self.regional()
            .then(|| {
                self.get_unchecked(world)
                    .map(|world| crate::ownership::ResourceOwner::block(world, pos))
            })
            .transpose()
    }

    pub(crate) fn owner_chunk(
        &self,
        world: &Resource<crate::pumpkin::plugin::world::World>,
        x: i32,
        z: i32,
    ) -> wasmtime::Result<Option<crate::ownership::ResourceOwner>> {
        self.regional()
            .then(|| {
                self.get_unchecked(world).map(|world| {
                    crate::ownership::ResourceOwner::chunk(
                        world,
                        pumpkin_util::math::vector2::Vector2::new(x, z),
                    )
                })
            })
            .transpose()
    }

    pub(crate) fn owner_area(
        &self,
        world: &Resource<crate::pumpkin::plugin::world::World>,
        min: pumpkin_util::math::position::BlockPos,
        max: pumpkin_util::math::position::BlockPos,
    ) -> wasmtime::Result<Option<crate::ownership::ResourceOwner>> {
        self.regional()
            .then(|| {
                self.get_unchecked(world)
                    .map(|world| crate::ownership::ResourceOwner::area(world, min, max))
            })
            .transpose()
    }

    pub(crate) fn regional(&self) -> bool {
        self.server
            .as_ref()
            .is_some_and(|server| server.advanced_config.world.region_tick_scheduler)
    }

    pub(crate) fn get_unchecked<T: FromResource>(
        &self,
        res: &Resource<T>,
    ) -> wasmtime::Result<&T::Internal> {
        Ok(self.resource_table.get(&Resource::new_borrow(res.rep()))?)
    }

    /// get a **borrowed** (or **owned**) [`Resource`]'s value from the resource table
    pub fn get<T: FromResource>(&self, res: &Resource<T>) -> wasmtime::Result<&T::Internal> {
        if let Some(owner) = self.resource_owner(res)? {
            owner.validate()?;
        }
        self.get_unchecked(res)
    }

    pub fn get_mut<T: FromResource>(
        &mut self,
        res: &Resource<T>,
    ) -> wasmtime::Result<&mut T::Internal> {
        if let Some(owner) = self.resource_owner(res)? {
            owner.validate()?;
        }
        Ok(self
            .resource_table
            .get_mut(&Resource::new_borrow(res.rep()))?)
    }

    /// always returns an owned [`Resource`]
    pub fn add<T: FromResource>(&mut self, item: T::Internal) -> wasmtime::Result<Resource<T>> {
        let owner = if self
            .server
            .as_ref()
            .is_some_and(|server| server.advanced_config.world.region_tick_scheduler)
        {
            T::owner(&item)
                .or_else(|| {
                    T::INHERIT_OWNER
                        .then(crate::ownership::current_owner)
                        .flatten()
                })
                .or_else(|| {
                    T::requires_owner(&item).then(crate::ownership::ResourceOwner::unresolved)
                })
        } else {
            None
        };
        let rep = self.resource_table.push(item)?.rep();
        self.resource_owners.remove(&rep);
        if let Some(owner) = owner {
            self.resource_owners.insert(rep, owner);
        }
        Ok(Resource::new_own(rep))
    }

    pub(crate) fn add_with_owner<T: FromResource>(
        &mut self,
        item: T::Internal,
        owner: crate::ownership::ResourceOwner,
    ) -> wasmtime::Result<Resource<T>> {
        let resource = self.add(item)?;
        if self.regional() {
            self.resource_owners.insert(resource.rep(), owner);
        }
        Ok(resource)
    }

    /// take the value of an **owned** [`Resource`] from the resource table
    pub fn take<T: FromResource>(&mut self, res: Resource<T>) -> wasmtime::Result<T::Internal> {
        debug_assert!(res.owned());
        if let Some(owner) = self.resource_owner(&res)? {
            owner.validate()?;
        }
        self.take_unchecked(res)
    }

    #[expect(
        clippy::needless_pass_by_value,
        reason = "Our 'cloning' then deletion of the handle wouldn't be sound if it still exists"
    )]
    pub(crate) fn take_unchecked<T: FromResource>(
        &mut self,
        res: Resource<T>,
    ) -> wasmtime::Result<T::Internal> {
        debug_assert!(res.owned());
        let item = self.resource_table.delete(Resource::new_own(res.rep()))?;
        self.resource_owners.remove(&res.rep());
        Ok(item)
    }

    /// requires an **owned** [`Resource`]
    pub fn drop<T: FromResource>(&mut self, res: Resource<T>) -> wasmtime::Result<()> {
        self.take_unchecked(res)?;
        Ok(())
    }

    pub fn discard<T: FromResource>(&mut self, res: Resource<T>) {
        let _ = self.drop(res);
    }

    pub fn discard_to_be_removed<T: FromResource>(&mut self, res: &Resource<T>) {
        assert!(res.owned());
        self.resource_owners.remove(&res.rep());
        let _ = self
            .resource_table
            .delete::<T::Internal>(Resource::new_own(res.rep()));
    }
}

/// This trait could also be replaced with a bunch of `with: {}` definitions in the-
/// bindgen! macro. That would however enforce that said macro stays in this crate.
pub trait FromResource: Sized + 'static
where
    Resource<Self>: Send + Sync + 'static,
{
    type Internal: Send + Sync + 'static;
    const INHERIT_OWNER: bool = false;
    fn requires_owner(_item: &Self::Internal) -> bool {
        false
    }
    fn owner(_item: &Self::Internal) -> Option<crate::ownership::ResourceOwner> {
        None
    }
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
