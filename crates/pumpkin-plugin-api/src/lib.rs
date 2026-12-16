//! Rust SDK for plugins targeting `pumpkin:plugin@0.3.0`.
//!
//! Implement [`Plugin`] and export it with [`register_plugin!`]. Register handlers in
//! [`Plugin::on_load`]; [`Plugin::new`] and [`Plugin::metadata`] stay synchronous.
//!
//! Generated imports are available through [`host`]. Their signatures follow the WIT:
//! await async calls. Constructors and event/task registration remain synchronous.
//! Recipe and enchantment registration helpers are async, as are the typed methods on
//! [`PersistentDataHolder`]. Initialization installs the SDK's `tracing` subscriber.
//!
//! Registry entries such as sounds and particles cross the API as ids the server assigns at
//! runtime. [`registries`] has an enum per registry that resolves them.
//!
//! A suspended callback may overlap another invocation in the same component. Do not
//! hold locks or mutable borrows across `.await`. Callback futures need not be `Send`.
//! Dropping a future does not undo host operations that have already completed.
//!
//! ## Early Development Warning
//! This SDK is in preview. Events are borrowed host resources that handlers read and edit
//! through [`events::EventRef`].
//!

use std::sync::Arc;

pub use registry::LocalBoxFuture;

/// Runs a future to completion on the calling thread.
///
/// A component never needs this: its exports are async and awaiting an import suspends the task.
/// A native plugin does, on any thread it owns rather than one the host called it on, such as a
/// JNI bridge's. Polling an async import needs a guest task context, and this installs one, so
/// the import can go through the host trampoline and block only this thread.
pub use wit_bindgen::block_on;

pub mod block;
pub mod datapack;
pub mod enchantment;
mod ext;
pub mod forms;
pub mod inventory;
pub mod item;
mod keys;
pub mod logging;
pub mod mobs;
mod owner;
pub mod permissions;
pub mod persistent_data;
pub mod recipe;
pub mod registries;
pub mod team;

pub mod ai;
pub mod commands;
pub mod display;
pub mod events;
pub mod gametest;
mod registry;
pub mod scheduler;
pub mod worldgen;

/// The generated `pumpkin:plugin@0.3.0` guest bindings
#[allow(
    clippy::all,
    clippy::pedantic,
    clippy::nursery,
    clippy::cargo,
    clippy::too_many_arguments,
    missing_docs
)]
pub mod wit {
    wit_bindgen::generate!({
        path: "../pumpkin-plugin-wit/v0.3",
        world: "plugin",
        pub_export_macro: true,
        additional_type_attributes: {
            "pumpkin:plugin/uuid@0.3.0/uuid": [#[derive(PartialEq, Eq, Hash)]],
        },
        chainable_methods: [
            "pumpkin:plugin/command@0.3.0#command",
            "pumpkin:plugin/command@0.3.0#command-node",
            "pumpkin:plugin/text@0.3.0#text-component"
        ]
    });
}

/// Host interfaces, with the async and synchronous functions the WIT declares
pub use wit::pumpkin::plugin as host;

/// Command WIT API re-exports.
pub mod command {
    pub use crate::wit::pumpkin::plugin::command::{
        Arg, ArgumentType, Command, CommandError, CommandNode, CommandSender, CommandSuggestion,
        CommandSuggestions, ConsumedArgs, StringType, SuggestionRequest,
    };
}

pub use wit::pumpkin::plugin::{
    advancement as advancement_wit, bedrock_packets, block_entity, boss_bar,
    command as command_wit, common,
    context::{self, MarketplaceMetadata},
    damage_types as damage_types_wit, data_components, datapack as datapack_wit,
    display as display_wit, enchantments as enchantments_wit, entity,
    entity_statuses as entity_statuses_wit, event as events_wit, game_events as game_events_wit,
    gui, i18n, inventory as inventory_wit, ipc, item_stack, java_dialogs, java_packets, particles,
    permission, player, potions as potions_wit, recipe as recipe_wit, scoreboard,
    screens as screens_wit, server, statistics as statistics_wit, uuid, world,
};

// Convenience re-exports of commonly-used plugin types so plugin authors can
// name them directly (e.g. build an `ItemStack` for a GUI or `/give`).
pub use block::{BlockStateTypeExt, BlockTypeExt, IntoBlockKey};
pub use datapack::{DatapackInfo, DatapackManager, EnablePosition};
pub use display::{
    BillboardMode, BlockDisplayEntity, DisplayEntity, DisplayEntityExt, DisplayTransformation,
    EntityDisplayExt, InteractionEntity, ItemDisplayEntity, ItemDisplayMode, Quaternionf,
    TextAlignment, TextDisplayEntity, TextDisplayEntityExt, TransformationBuilder, Vector3f,
};
pub use enchantment::{
    AttributeModifierSlot, CustomEnchantment, CustomEnchantmentValue, Enchantment,
    EnchantmentBuilder, EnchantmentError, EnchantmentManager, RegistrableEnchantment,
};
pub use entity_statuses_wit::EntityStatus;
pub use events::{EventAccessError, EventHandler, EventKind, EventRef};
pub use ext::player::{PlayerCooldownExt, PlayerEnderChestExt};
pub use host::game_rules::GameRuleValue;
pub use host::world::{ChunkBuffer, GenerationPhase};
pub use inventory::{Inventory, PlayerInventory};
pub use item::{IntoItemKey, ItemStackExt};
pub use mobs::{
    Ageable, AgeableData, Cat, CatData, Creeper, CreeperData, DyeColor, Enderman, EndermanData,
    EntityCastExt, Fox, FoxData, IronGolem, IronGolemData, MobCast, MobData, Sheep, SheepData,
    Shulker, ShulkerData, Slime, SlimeData, Villager, VillagerData, VillagerProfession, Wolf,
    WolfData, Zombie, ZombieData,
};
pub use persistent_data::PersistentDataHolder;
pub use recipe::{
    CookingRecipeBuilder, Ingredient, RecipeCategory, RecipeError, RecipeManager,
    RegistrableRecipe, ShapedRecipeBuilder, ShapelessRecipeBuilder,
};
pub use registries::{
    Attribute, Biome, CustomStatistic, DamageType, DataComponent, EntityType, GameEvent, GameRule,
    Particle, PotionType, Screen, Sound, StatisticCategory,
};
pub use team::{PlayerTeamExt, ScoreboardTeamExt, Team, TeamSettingsBuilder};
pub use wit::pumpkin::plugin::attributes::{AttributeModifier, ModifierOperation};
pub use wit::pumpkin::plugin::item_stack::{ItemAttributeModifier, ItemStack};
pub use wit::pumpkin::plugin::player::{
    BedrockMinecraftVersion, BedrockPlayer, JavaMinecraftVersion, JavaPlayer, Player,
};
pub use wit::pumpkin::plugin::scoreboard::{CollisionRule, NametagVisibility, TeamSettings};
pub use wit::pumpkin::plugin::server::Dimension;
pub use wit::pumpkin::plugin::world::{
    Block, BlockDirection, BlockState, BlockStateInfo, Flammable, LivingEntity, Mob, PathNodeType,
    RayTraceBlockResult, RayTraceEntityResult, RaycastResult, World, WorldBorder,
};
pub use worldgen::{ChunkGenerator, GeneratorManager, register_chunk_generator};

/// Advancement WIT API re-exports.
pub mod advancement {
    pub use crate::wit::pumpkin::plugin::advancement::{
        AdvancementDisplay, AdvancementInfo, AdvancementProgress, FrameType,
    };
}

/// Java dialog WIT API re-exports.
pub mod java_dialog {
    pub use crate::wit::pumpkin::plugin::java_dialogs::{
        Action, ActionButton, AfterAction, CustomClickAction, Dialog, DialogBody, DialogInput,
        DialogInputBool, DialogInputNumberRange, DialogInputSingleOption, DialogInputText,
        DialogType, Link, LinkLabel, LinkType,
    };
}

// The types most plugins name directly
pub use host::{
    context::Context,
    event::{Event, EventPriority, EventType},
    ipc::{IpcMessage, PluginId},
    server::Server,
    text::{self, TextComponent},
    world::Entity,
};

/// The result type used by plugin callbacks
pub type Result<T, E = String> = core::result::Result<T, E>;

pub use wit::exports::pumpkin::plugin::plugin_loader::LoaderError;
pub use wit::pumpkin::plugin::metadata::PluginMetadata;

/// The entry point of a plugin
///
/// Implement it on one type and hand that type to [`register_plugin!`]; the host creates it once
/// and then drives it through [`on_load`](Self::on_load), the callbacks and [`on_unload`](Self::on_unload)
///
/// Only [`new`](Self::new) and [`metadata`](Self::metadata) are required
#[allow(
    async_fn_in_trait,
    unused_variables,
    reason = "guest futures are intentionally not Send and defaults ignore their arguments"
)]
pub trait Plugin: Send + Sync + 'static {
    /// Creates the plugin
    ///
    /// The host calls this once, from the `plugin` resource's constructor, for bootstrap wiring
    /// The [`Context`] and awaitable setup belong in [`on_load`](Self::on_load)
    fn new() -> Self
    where
        Self: Sized;

    /// Returns a pure snapshot of the plugin metadata
    ///
    /// The host reads this once, right after the plugin is created; it is a synchronous export
    /// that returns by value, so it must not call host imports
    fn metadata(&self) -> PluginMetadata;

    /// Called when the plugin is loaded
    ///
    /// This is where handlers are registered, through the [`Context`] for events, commands,
    /// permissions and plugin loaders and through the [`scheduler`], [`ai`] and [`worldgen`]
    /// modules for the rest. They belong to this plugin and are dropped after its
    /// [`on_unload`](Self::on_unload)
    ///
    /// # Errors
    ///
    /// An error fails the load: the host reports it as an initialization failure, calls
    /// [`on_unload`](Self::on_unload) and discards the plugin
    async fn on_load(&self, context: Context) -> Result<()> {
        Ok(())
    }

    /// Called before the plugin goes away
    ///
    /// The host also calls this after a failed [`on_load`](Self::on_load), so it has to cope with
    /// registrations that are only partly done
    ///
    /// # Errors
    ///
    /// The host ignores the result at every call site, so an error here is dropped
    async fn on_unload(&self, context: Context) -> Result<()> {
        Ok(())
    }

    /// Called when another plugin sends this one a message with [`host::ipc::send_ipc_message`]
    ///
    /// `sender` is the name of the sending plugin, and the sender awaits the reply; the default
    /// rejects every message
    ///
    /// # Errors
    ///
    /// The error string reaches the sender as the inner `Err` of its `send_ipc_message` call
    async fn handle_ipc_message(
        &self,
        sender: PluginId,
        message: IpcMessage,
    ) -> Result<IpcMessage, String> {
        Err("this plugin cannot receive messages".to_string())
    }
}

/// A plugin a [`PluginLoader`] loaded
///
/// Every [`Plugin`] is one. A loader whose plugins are not types of their own, such as a bridge
/// to another language, implements this instead, as it has no use for [`Plugin::new`]
pub trait LoadedPlugin: Send + Sync + 'static {
    /// See [`Plugin::metadata`]
    fn metadata(&self) -> PluginMetadata;

    /// See [`Plugin::on_load`]
    fn on_load(&self, context: Context) -> LocalBoxFuture<'_, Result<()>>;

    /// See [`Plugin::on_unload`]
    fn on_unload(&self, context: Context) -> LocalBoxFuture<'_, Result<()>>;

    /// See [`Plugin::handle_ipc_message`]
    fn handle_ipc_message(
        &self,
        sender: PluginId,
        message: IpcMessage,
    ) -> LocalBoxFuture<'_, Result<IpcMessage, String>>;
}

impl<P: Plugin> LoadedPlugin for P {
    fn metadata(&self) -> PluginMetadata {
        Plugin::metadata(self)
    }

    fn on_load(&self, context: Context) -> LocalBoxFuture<'_, Result<()>> {
        Box::pin(Plugin::on_load(self, context))
    }

    fn on_unload(&self, context: Context) -> LocalBoxFuture<'_, Result<()>> {
        Box::pin(Plugin::on_unload(self, context))
    }

    fn handle_ipc_message(
        &self,
        sender: PluginId,
        message: IpcMessage,
    ) -> LocalBoxFuture<'_, Result<IpcMessage, String>> {
        Box::pin(Plugin::handle_ipc_message(self, sender, message))
    }
}

/// Loads plugins from files the server finds in its plugin directory
///
/// Register one with [`Context::register_loader`]. The server offers it every file no other
/// loader claimed, including ones it found before the loader was registered
#[allow(
    async_fn_in_trait,
    unused_variables,
    reason = "guest futures are intentionally not Send and defaults ignore their arguments"
)]
pub trait PluginLoader: Send + Sync + 'static {
    /// Whether this loader loads the file at `path`. Must not call host imports
    fn can_load(&self, path: &str) -> bool;

    /// Loads the plugin in the file at `path`. The server calls its `on_load` next
    ///
    /// # Errors
    ///
    /// The server logs the error and leaves the file unloaded
    async fn load(&self, path: &str) -> Result<Box<dyn LoadedPlugin>, LoaderError>;

    /// Whether this loader's plugins can unload while the server runs. Must not call host imports
    fn can_unload(&self) -> bool {
        true
    }

    /// Releases a plugin after its `on_unload`. Its handlers are already dropped
    ///
    /// # Errors
    ///
    /// The server logs the error; the plugin is gone either way
    async fn unload(&self, plugin: &dyn LoadedPlugin) -> Result<(), LoaderError> {
        Ok(())
    }
}

trait ErasedLoader: Send + Sync {
    fn can_load(&self, path: &str) -> bool;
    fn load<'a>(
        &'a self,
        path: &'a str,
    ) -> LocalBoxFuture<'a, Result<Box<dyn LoadedPlugin>, LoaderError>>;
    fn can_unload(&self) -> bool;
    fn unload<'a>(
        &'a self,
        plugin: &'a dyn LoadedPlugin,
    ) -> LocalBoxFuture<'a, Result<(), LoaderError>>;
}

impl<L: PluginLoader> ErasedLoader for L {
    fn can_load(&self, path: &str) -> bool {
        PluginLoader::can_load(self, path)
    }

    fn load<'a>(
        &'a self,
        path: &'a str,
    ) -> LocalBoxFuture<'a, Result<Box<dyn LoadedPlugin>, LoaderError>> {
        Box::pin(PluginLoader::load(self, path))
    }

    fn can_unload(&self) -> bool {
        PluginLoader::can_unload(self)
    }

    fn unload<'a>(
        &'a self,
        plugin: &'a dyn LoadedPlugin,
    ) -> LocalBoxFuture<'a, Result<(), LoaderError>> {
        Box::pin(PluginLoader::unload(self, plugin))
    }
}

static LOADERS: registry::Registry<dyn ErasedLoader> = registry::Registry::new();

impl Context {
    /// Registers a plugin loader for this plugin
    ///
    /// The loader goes away when this plugin unloads, after the plugins it loaded unload
    pub async fn register_loader(&self, loader: impl PluginLoader) {
        let id = LOADERS.register(Arc::new(loader));
        self.register_plugin_loader(id).await;
    }
}

/// The functions [`register_plugin!`] forwards every export to, not part of the public API
///
/// Each one is a thin hop into a table in this crate; keeping them here instead of in the macro
/// means the logic is compiled once and the expansion stays easy to read
#[doc(hidden)]
pub mod runtime {
    use std::sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    };

    use super::{
        Context, IpcMessage, LOADERS, LoadedPlugin, LoaderError, Plugin, PluginId, PluginMetadata,
        Result,
    };
    use crate::{
        Event, Server, ai, commands, events,
        host::{
            command::{
                CommandError, CommandSender, CommandSuggestions, ConsumedArgs, SuggestionRequest,
            },
            world::{ChunkBuffer, Entity, GenerationPhase},
        },
        owner::{self, OwnerId},
        registry, scheduler, worldgen,
    };

    pub use crate::gametest::{
        invoke_async_test, invoke_block_predicate, invoke_entity_predicate, invoke_test,
        invoke_void,
    };

    /// One plugin of the component: the one it is loaded as, or one its loaders loaded
    pub struct Instance {
        owner: OwnerId,
        plugin: Arc<dyn LoadedPlugin>,
    }

    impl Instance {
        /// The plugin the component is loaded as
        pub fn main<P: Plugin>() -> Self {
            let _ = tracing::subscriber::set_global_default(crate::logging::WitSubscriber::new());
            Self {
                owner: owner::MAIN,
                plugin: Arc::new(owner::scope_sync(owner::MAIN, P::new)),
            }
        }

        fn loaded(plugin: Box<dyn LoadedPlugin>) -> Self {
            static NEXT_OWNER: AtomicU32 = AtomicU32::new(owner::MAIN + 1);
            Self {
                owner: NEXT_OWNER.fetch_add(1, Ordering::Relaxed),
                plugin: Arc::from(plugin),
            }
        }

        #[must_use]
        pub fn metadata(&self) -> PluginMetadata {
            owner::scope_sync(self.owner, || self.plugin.metadata())
        }

        pub async fn on_load(&self, context: Context) -> Result<()> {
            owner::scope(self.owner, self.plugin.on_load(context)).await
        }

        pub async fn on_unload(&self, context: Context) -> Result<()> {
            let result = owner::scope(self.owner, self.plugin.on_unload(context)).await;
            scheduler::cancel_owned(self.owner);
            registry::drop_owner(self.owner);
            result
        }

        pub async fn handle_ipc_message(
            &self,
            sender: PluginId,
            message: IpcMessage,
        ) -> Result<IpcMessage, String> {
            owner::scope(self.owner, self.plugin.handle_ipc_message(sender, message)).await
        }
    }

    fn no_loader(loader: u32) -> LoaderError {
        LoaderError::Other(format!("this plugin has no loader {loader}"))
    }

    #[must_use]
    pub fn loader_can_load(loader: u32, path: &str) -> bool {
        LOADERS
            .get(loader)
            .is_some_and(|(owner, loader)| owner::scope_sync(owner, || loader.can_load(path)))
    }

    pub async fn loader_load(loader: u32, path: String) -> Result<Instance, LoaderError> {
        let (owner, handler) = LOADERS.get(loader).ok_or_else(|| no_loader(loader))?;
        owner::scope(owner, handler.load(&path))
            .await
            .map(Instance::loaded)
    }

    #[must_use]
    pub fn loader_can_unload(loader: u32) -> bool {
        LOADERS
            .get(loader)
            .is_some_and(|(owner, loader)| owner::scope_sync(owner, || loader.can_unload()))
    }

    pub async fn loader_unload(loader: u32, instance: &Instance) -> Result<(), LoaderError> {
        let (owner, handler) = LOADERS.get(loader).ok_or_else(|| no_loader(loader))?;
        owner::scope(owner, handler.unload(&*instance.plugin)).await
    }

    pub async fn handle_event(event_id: u32, server: Server, event: &Event) {
        events::dispatch(event_id, server, event).await;
    }

    pub async fn handle_command(
        command_id: u32,
        sender: CommandSender,
        server: Server,
        args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        commands::dispatch_command(command_id, sender, server, args).await
    }

    pub async fn handle_command_suggestion(
        handler_id: u32,
        sender: CommandSender,
        server: Server,
        request: SuggestionRequest,
    ) -> CommandSuggestions {
        commands::dispatch_suggestion(handler_id, sender, server, request).await
    }

    pub async fn handle_task(handler_id: u32, server: Server) {
        scheduler::dispatch(handler_id, server).await;
    }

    pub async fn handle_ai_goal_can_start(goal_id: u32, server: Server, entity: Entity) -> bool {
        ai::can_start(goal_id, server, entity).await
    }

    pub async fn handle_ai_goal_should_continue(
        goal_id: u32,
        server: Server,
        entity: Entity,
    ) -> bool {
        ai::should_continue(goal_id, server, entity).await
    }

    pub async fn handle_ai_goal_start(goal_id: u32, server: Server, entity: Entity) {
        ai::start(goal_id, server, entity).await;
    }

    pub async fn handle_ai_goal_tick(goal_id: u32, server: Server, entity: Entity) {
        ai::tick(goal_id, server, entity).await;
    }

    pub async fn handle_ai_goal_stop(goal_id: u32, server: Server, entity: Entity) {
        ai::stop(goal_id, server, entity).await;
    }

    pub async fn handle_generate_phase(
        generator_id: u32,
        phase: GenerationPhase,
        chunk: ChunkBuffer,
    ) {
        worldgen::dispatch(generator_id, phase, chunk).await;
    }
}

/// Runtime glue used by [`register_plugin!`] on native (`cdylib`) targets to bridge
/// `wit-bindgen`'s Rust-level `register_import_resolver` and `cabi_realloc` to the host loader
#[cfg(not(target_family = "wasm"))]
#[doc(hidden)]
pub mod native_wit_rt {
    use core::ptr::NonNull;

    struct SendPtr(*mut ());

    // SAFETY: The host passes a thread-safe context pointer (or null) alongside a `'static`
    // resolver function pointer whose lifetime spans the loaded dynamic library.
    unsafe impl Send for SendPtr {}
    // SAFETY: Same as `Send`; the host resolver is required to be safe to invoke concurrently.
    unsafe impl Sync for SendPtr {}

    pub unsafe fn cabi_realloc(
        old_ptr: *mut u8,
        old_len: usize,
        align: usize,
        new_len: usize,
    ) -> *mut u8 {
        // SAFETY: forwards the host's allocation request unchanged to wit-bindgen's allocator.
        unsafe { wit_bindgen::rt::cabi_realloc(old_ptr, old_len, align, new_len) }
    }

    pub unsafe fn set_import_resolver(
        resolver: unsafe extern "C" fn(*mut (), *const u8, usize, *const u8, usize) -> *mut (),
        ctx: *mut (),
    ) {
        let ctx = SendPtr(ctx);
        // SAFETY: the resolver and context stay valid for the lifetime of the loaded library.
        unsafe {
            wit_bindgen::rt::register_import_resolver(move |module, name| {
                let ctx = &ctx;
                let ptr = resolver(
                    ctx.0,
                    module.as_ptr(),
                    module.len(),
                    name.as_ptr(),
                    name.len(),
                );
                NonNull::new(ptr)
            });
        }
    }
}

/// Registers a type as the plugin and exports the plugin world from the final component
///
/// Call it once, at the top level of the plugin crate, with a type that implements [`Plugin`]
///
/// # Why this is a macro
///
/// The `plugin` resource's constructor has to construct your plugin type, and the generated
/// `Guest` traits are implemented in the crate that exports them
///
/// The macro implements the `Guest` traits of the world (the callbacks, the `plugin` resource,
/// plugin loaders and the `GameTest` callbacks) on private types and exports them, so no symbol
/// has to be resolved at link time; each method forwards to this crate's tables and holds no
/// logic of its own
///
/// ```rust,ignore
/// register_plugin!(MyPlugin);
/// ```
#[macro_export]
macro_rules! register_plugin {
    ($plugin_type:ty) => {
        const _: () = {
            struct PumpkinPluginComponent;

            struct PumpkinPluginInstance($crate::runtime::Instance);

            impl $crate::wit::exports::pumpkin::plugin::plugin_instance::GuestPlugin
                for PumpkinPluginInstance
            {
                fn new() -> Self {
                    Self($crate::runtime::Instance::main::<$plugin_type>())
                }

                fn metadata(&self) -> $crate::PluginMetadata {
                    self.0.metadata()
                }

                async fn on_load(
                    &self,
                    context: $crate::host::context::Context,
                ) -> ::core::result::Result<(), ::std::string::String> {
                    self.0.on_load(context).await
                }

                async fn on_unload(
                    &self,
                    context: $crate::host::context::Context,
                ) -> ::core::result::Result<(), ::std::string::String> {
                    self.0.on_unload(context).await
                }

                async fn on_ipc_message(
                    &self,
                    sender: $crate::host::ipc::PluginId,
                    message: $crate::host::ipc::IpcMessage,
                ) -> ::core::result::Result<$crate::host::ipc::IpcMessage, ::std::string::String>
                {
                    self.0.handle_ipc_message(sender, message).await
                }
            }

            impl $crate::wit::exports::pumpkin::plugin::plugin_instance::Guest
                for PumpkinPluginComponent
            {
                type Plugin = PumpkinPluginInstance;
            }

            impl $crate::wit::exports::pumpkin::plugin::plugin_loader::Guest
                for PumpkinPluginComponent
            {
                fn can_load(loader: u32, path: ::std::string::String) -> bool {
                    $crate::runtime::loader_can_load(loader, &path)
                }

                async fn load(
                    loader: u32,
                    path: ::std::string::String,
                ) -> ::core::result::Result<
                    $crate::wit::exports::pumpkin::plugin::plugin_instance::Plugin,
                    $crate::LoaderError,
                > {
                    $crate::runtime::loader_load(loader, path)
                        .await
                        .map(|instance| {
                            $crate::wit::exports::pumpkin::plugin::plugin_instance::Plugin::new(
                                PumpkinPluginInstance(instance),
                            )
                        })
                }

                fn can_unload(loader: u32) -> bool {
                    $crate::runtime::loader_can_unload(loader)
                }

                async fn unload(
                    loader: u32,
                    plugin: $crate::wit::exports::pumpkin::plugin::plugin_instance::PluginBorrow<
                        '_,
                    >,
                ) -> ::core::result::Result<(), $crate::LoaderError> {
                    $crate::runtime::loader_unload(loader, &plugin.get::<PumpkinPluginInstance>().0)
                        .await
                }
            }

            impl $crate::wit::Guest for PumpkinPluginComponent {
                async fn handle_event(
                    event_id: u32,
                    server: $crate::host::server::Server,
                    event: &$crate::host::event::Event,
                ) {
                    $crate::runtime::handle_event(event_id, server, event).await;
                }

                async fn handle_command(
                    command_id: u32,
                    sender: $crate::host::command::CommandSender,
                    server: $crate::host::server::Server,
                    args: $crate::host::command::ConsumedArgs,
                ) -> ::core::result::Result<i32, $crate::host::command::CommandError> {
                    $crate::runtime::handle_command(command_id, sender, server, args).await
                }

                async fn handle_command_suggestion(
                    handler_id: u32,
                    sender: $crate::host::command::CommandSender,
                    server: $crate::host::server::Server,
                    request: $crate::host::command::SuggestionRequest,
                ) -> $crate::host::command::CommandSuggestions {
                    $crate::runtime::handle_command_suggestion(handler_id, sender, server, request)
                        .await
                }

                async fn handle_task(handler_id: u32, server: $crate::host::server::Server) {
                    $crate::runtime::handle_task(handler_id, server).await;
                }

                async fn handle_ai_goal_can_start(
                    goal_id: u32,
                    server: $crate::host::server::Server,
                    entity: $crate::host::world::Entity,
                ) -> bool {
                    $crate::runtime::handle_ai_goal_can_start(goal_id, server, entity).await
                }

                async fn handle_ai_goal_should_continue(
                    goal_id: u32,
                    server: $crate::host::server::Server,
                    entity: $crate::host::world::Entity,
                ) -> bool {
                    $crate::runtime::handle_ai_goal_should_continue(goal_id, server, entity).await
                }

                async fn handle_ai_goal_start(
                    goal_id: u32,
                    server: $crate::host::server::Server,
                    entity: $crate::host::world::Entity,
                ) {
                    $crate::runtime::handle_ai_goal_start(goal_id, server, entity).await;
                }

                async fn handle_ai_goal_tick(
                    goal_id: u32,
                    server: $crate::host::server::Server,
                    entity: $crate::host::world::Entity,
                ) {
                    $crate::runtime::handle_ai_goal_tick(goal_id, server, entity).await;
                }

                async fn handle_ai_goal_stop(
                    goal_id: u32,
                    server: $crate::host::server::Server,
                    entity: $crate::host::world::Entity,
                ) {
                    $crate::runtime::handle_ai_goal_stop(goal_id, server, entity).await;
                }

                async fn handle_generate_phase(
                    generator_id: u32,
                    phase: $crate::host::world::GenerationPhase,
                    chunk: $crate::host::world::ChunkBuffer,
                ) {
                    $crate::runtime::handle_generate_phase(generator_id, phase, chunk).await;
                }
            }

            impl $crate::wit::exports::pumpkin::plugin::gametest_callbacks::Guest
                for PumpkinPluginComponent
            {
                fn invoke_void(callback: $crate::gametest::VoidCallbackId) {
                    $crate::runtime::invoke_void(&callback);
                }

                fn invoke_test(
                    callback: $crate::gametest::TestCallbackId,
                    test: $crate::gametest::Test,
                ) {
                    $crate::runtime::invoke_test(&callback, test);
                }

                async fn invoke_async_test(
                    callback: $crate::gametest::AsyncTestCallbackId,
                    test: $crate::gametest::Test,
                ) {
                    $crate::runtime::invoke_async_test(&callback, test).await;
                }

                fn invoke_block_predicate(
                    callback: $crate::gametest::BlockPredicateCallbackId,
                    permutation: $crate::gametest::BlockPermutation,
                ) -> bool {
                    $crate::runtime::invoke_block_predicate(&callback, permutation)
                }

                fn invoke_entity_predicate(
                    callback: $crate::gametest::EntityPredicateCallbackId,
                    entity: &$crate::host::world::Entity,
                ) -> bool {
                    $crate::runtime::invoke_entity_predicate(&callback, entity)
                }
            }

    $crate::wit::export!(PumpkinPluginComponent with_types_in $crate::wit);

            #[cfg(not(target_family = "wasm"))]
            #[unsafe(export_name = "__pumpkin_native_wit_cabi_realloc")]
            pub unsafe extern "C" fn __pumpkin_native_wit_cabi_realloc(
                old_ptr: *mut u8,
                old_len: usize,
                align: usize,
                new_len: usize,
            ) -> *mut u8 {
                unsafe { $crate::native_wit_rt::cabi_realloc(old_ptr, old_len, align, new_len) }
            }

            #[cfg(not(target_family = "wasm"))]
            #[unsafe(export_name = "__pumpkin_native_wit_set_import_resolver")]
            pub unsafe extern "C" fn __pumpkin_native_wit_set_import_resolver(
                resolver: unsafe extern "C" fn(
                    *mut (),
                    *const u8,
                    usize,
                    *const u8,
                    usize,
                ) -> *mut (),
                ctx: *mut (),
            ) {
                unsafe { $crate::native_wit_rt::set_import_resolver(resolver, ctx) };
            }
        };
    };
}
