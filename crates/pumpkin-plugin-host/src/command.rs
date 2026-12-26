use crate::{HostContext, HostResult};
use pumpkin_core::{
    command::{
        CommandSender as Sender,
        argument_builder::{
            ArgumentBuilder, CommandArgumentBuilder, LiteralArgumentBuilder,
            RequiredArgumentBuilder, argument, command, literal,
        },
        argument_types::{
            block::BlockArgumentType,
            block_predicate::BlockPredicateArgumentType,
            component::ComponentArgumentType,
            coordinates::{
                block_pos::BlockPosArgumentType, rotation::RotationArgumentType,
                vec2::Vec2ArgumentType, vec3::Vec3ArgumentType,
            },
            core::{
                bool::BoolArgumentType, double::DoubleArgumentType, float::FloatArgumentType,
                integer::IntegerArgumentType, long::LongArgumentType, string::StringArgumentType,
            },
            entity::EntityArgumentType,
            entity_anchor::EntityAnchorArgumentType,
            game_profile::GameProfileArgumentType,
            gamemode::GameModeArgumentType,
            identifier::IdentifierArgumentType,
            item::ItemStackArgumentType,
            item_predicate::ItemPredicateArgumentType,
            time::TimeArgumentType,
        },
        context::command_context::CommandContext,
        errors::error_types::DISPATCHER_PARSE_EXCEPTION,
        node::{CommandExecutor, CommandExecutorResult, detached::DetachedNode},
        suggestion::{
            provider::SuggestionProvider,
            suggestions::{Suggestions, SuggestionsBuilder},
        },
    },
    server::Server,
};
use pumpkin_macros::api;
use pumpkin_util::text::color::{Color, NamedColor};
use ref_cast::RefCast;
use std::{
    collections::HashMap,
    sync::{Arc, Weak},
};

pub const API_SINCE: &str = "0.1.0";
pub const API_REEXPORTS: &[&str] = &["world.entity", "item-stack.item-stack", "server.server"];

#[api(import = "world")]
pub type World = Arc<pumpkin_core::world::World>;
#[api(import = "player")]
pub type Player = Arc<pumpkin_core::entity::player::Player>;
#[api(import = "block-entity")]
pub type CommandBlockEntity = Arc<pumpkin_core::block::entities::command_block::CommandBlockEntity>;
#[api(import = "common")]
pub type Position = (f64, f64, f64);
#[api(import = "common")]
pub type BlockPos = crate::common::BlockPos;
#[api(import = "common")]
pub type Locale = pumpkin_util::translation::Locale;
#[api(import = "common")]
pub type GameMode = pumpkin_util::GameMode;
#[api(import = "server")]
pub type Difficulty = pumpkin_util::Difficulty;
#[api(import = "text")]
pub type TextComponent = pumpkin_util::text::TextComponent;

#[api]
pub enum CommandError {
    InvalidConsumption(Option<String>),
    InvalidRequirement,
    PermissionDenied,
    CommandFailed(TextComponent),
}

pub struct CommandNode(Node);

#[api(resource)]
impl CommandNode {
    #[must_use]
    pub fn literal(name: String) -> Self {
        Self(Node::Literal(literal(name)))
    }

    pub fn argument(name: String, r#type: ArgumentType) -> HostResult<Self, String> {
        let node = match r#type {
            ArgumentType::Bool => Node::Argument(argument(name, BoolArgumentType)),
            ArgumentType::Float((min, max)) => Node::Argument(argument(
                name,
                FloatArgumentType::new(min.unwrap_or(f32::MIN), max.unwrap_or(f32::MAX)),
            )),
            ArgumentType::Double((min, max)) => Node::Argument(argument(
                name,
                DoubleArgumentType::new(min.unwrap_or(f64::MIN), max.unwrap_or(f64::MAX)),
            )),
            ArgumentType::Integer((min, max)) => Node::Argument(argument(
                name,
                IntegerArgumentType::new(min.unwrap_or(i32::MIN), max.unwrap_or(i32::MAX)),
            )),
            ArgumentType::Long((min, max)) => Node::Argument(argument(
                name,
                LongArgumentType::new(min.unwrap_or(i64::MIN), max.unwrap_or(i64::MAX)),
            )),
            ArgumentType::String(st) => match st {
                StringType::SingleWord => {
                    Node::Argument(argument(name, StringArgumentType::SingleWord))
                }
                StringType::Quotable => {
                    Node::Argument(argument(name, StringArgumentType::QuotablePhrase))
                }
                StringType::Greedy => {
                    Node::Argument(argument(name, StringArgumentType::GreedyPhrase))
                }
            },
            ArgumentType::Entities => Node::Argument(argument(name, EntityArgumentType::Entities)),
            ArgumentType::Entity => Node::Argument(argument(name, EntityArgumentType::Entity)),
            ArgumentType::Players => Node::Argument(argument(name, EntityArgumentType::Players)),
            ArgumentType::GameProfile => Node::Argument(argument(name, GameProfileArgumentType)),
            ArgumentType::BlockPos => Node::Argument(argument(name, BlockPosArgumentType)),
            ArgumentType::Position3d => Node::Argument(argument(name, Vec3ArgumentType::Default)),
            ArgumentType::Position2d => Node::Argument(argument(name, Vec2ArgumentType::Default)),
            ArgumentType::BlockState => Node::Argument(argument(name, BlockArgumentType)),
            ArgumentType::BlockPredicate => {
                Node::Argument(argument(name, BlockPredicateArgumentType))
            }
            ArgumentType::Item => Node::Argument(argument(name, ItemStackArgumentType)),
            ArgumentType::ItemPredicate => {
                Node::Argument(argument(name, ItemPredicateArgumentType))
            }
            ArgumentType::Component => Node::Argument(argument(name, ComponentArgumentType)),
            ArgumentType::Rotation => Node::Argument(argument(name, RotationArgumentType)),
            ArgumentType::ResourceLocation | ArgumentType::Resource(_) => {
                Node::Argument(argument(name, IdentifierArgumentType))
            }
            ArgumentType::EntityAnchor => Node::Argument(argument(name, EntityAnchorArgumentType)),
            ArgumentType::Gamemode => Node::Argument(argument(name, GameModeArgumentType)),
            ArgumentType::Difficulty => {
                Node::Argument(argument(name, StringArgumentType::SingleWord))
            }
            ArgumentType::Time(min) => {
                Node::Argument(argument(name, TimeArgumentType::new(min.unwrap_or(0))))
            }
            _ => {
                return Err(format!("Unimplemented argument type: {type:?}"));
            }
        };

        Ok(Self(node))
    }

    pub fn then(&mut self, node: Self) {
        self.0 = self.take().then(node.0);
    }

    pub fn execute_with_handler_id(
        &mut self,
        ctx: &HostContext<'_>,
        handler_id: u32,
    ) -> HostResult<()> {
        let handler = Handler::new(ctx, handler_id)?;
        self.0 = self.take().executes(handler);
        Ok(())
    }

    pub fn suggest_with_handler_id(
        &mut self,
        ctx: &HostContext<'_>,
        handler_id: u32,
    ) -> HostResult<()> {
        let handler = Handler::new(ctx, handler_id)?;
        self.0 = self.take().suggests(handler);
        Ok(())
    }

    pub const fn require_with_handler_id(&mut self, handler_id: u32) -> HostResult<()> {
        let _ = handler_id;
        Err("require_with_handler_id not implemented")
    }

    /// Requires the given permission to use this node or see it in command suggestions.
    #[api(since = "0.3.0")]
    pub fn require_permission(&mut self, permission: String) {
        self.0 = self.take().requires(permission);
    }
}

impl CommandNode {
    fn take(&mut self) -> Node {
        std::mem::replace(&mut self.0, Node::Literal(literal("")))
    }
}

enum Node {
    Literal(LiteralArgumentBuilder),
    Argument(RequiredArgumentBuilder),
}

impl Node {
    #[must_use]
    fn requires(self, permission: String) -> Self {
        match self {
            Self::Literal(b) => Self::Literal(b.requires(permission)),
            Self::Argument(b) => Self::Argument(b.requires(permission)),
        }
    }

    #[must_use]
    fn then(self, child: Self) -> Self {
        match self {
            Self::Literal(b) => Self::Literal(b.then(child.into_detached_node())),
            Self::Argument(b) => Self::Argument(b.then(child.into_detached_node())),
        }
    }

    #[must_use]
    fn executes(self, executor: Handler) -> Self {
        match self {
            Self::Literal(b) => Self::Literal(b.executes(executor)),
            Self::Argument(b) => Self::Argument(b.executes(executor)),
        }
    }

    #[must_use]
    fn suggests(self, provider: Handler) -> Self {
        match self {
            Self::Literal(b) => Self::Literal(b),
            Self::Argument(b) => Self::Argument(b.suggests(provider)),
        }
    }

    #[must_use]
    fn into_detached_node(self) -> DetachedNode {
        match self {
            Self::Literal(b) => DetachedNode::Literal(b.build()),
            Self::Argument(b) => DetachedNode::Argument(b.build()),
        }
    }
}

#[api]
pub struct SuggestionRequest {
    pub input: String,
    pub cursor: u32,
    pub start: u32,
    pub remaining: String,
}

#[api]
pub struct CommandSuggestion {
    pub value: String,
    pub tooltip: Option<TextComponent>,
}

#[api]
pub struct CommandSuggestions {
    pub start: u32,
    pub length: u32,
    pub values: Vec<CommandSuggestion>,
}

#[api]
#[derive(Debug)]
pub enum ArgumentType {
    Bool,
    Float((Option<f32>, Option<f32>)),
    Double((Option<f64>, Option<f64>)),
    Integer((Option<i32>, Option<i32>)),
    Long((Option<i64>, Option<i64>)),
    String(StringType),
    Entities,
    Entity,
    Players,
    GameProfile,
    BlockPos,
    ColumnPos,
    Position3d,
    Position2d,
    BlockState,
    BlockPredicate,
    Item,
    ItemPredicate,
    Color,
    Component,
    Style,
    Message,
    NbtCompoundTag,
    NbtTag,
    NbtPath,
    Objective,
    ObjectiveCriteria,
    Operation,
    Particle,
    Angle,
    Rotation,
    ScoreboardSlot,
    ScoreHolder(bool),
    Swizzle,
    Team,
    ItemSlot,
    ResourceLocation,
    MobEffect,
    Function,
    EntityAnchor,
    IntRange,
    FloatRange,
    Dimension,
    Gamemode,
    Difficulty,
    Time(Option<i32>),
    Resource(String),
    ResourceOrTag(String),
    ResourceOrTagKey(String),
    ResourceKey(String),
    TemplateMirror,
    TemplateRotation,
    Uuid,
}

#[api]
pub struct EntityArgument {
    pub single: bool,
    pub players_only: bool,
}

#[api]
pub enum CommandSenderType {
    Rcon,
    Console,
    Player(Player),
    CommandBlock((CommandBlockEntity, World)),
    Dummy,
}

#[api(mirror = pumpkin_util::PermissionLvl)]
#[derive(Clone, Copy)]
pub enum PermissionLevel {
    Zero,
    One,
    Two,
    Three,
    Four,
}

#[repr(transparent)]
#[derive(RefCast)]
pub struct CommandSender(pub Sender);

impl<'a> From<&'a Sender> for &'a CommandSender {
    fn from(sender: &'a Sender) -> Self {
        CommandSender::ref_cast(sender)
    }
}

#[api(resource, mapped)]
impl CommandSender {
    #[must_use]
    pub fn get_command_sender_type(&self) -> CommandSenderType {
        match self.0.clone() {
            Sender::Console => CommandSenderType::Console,
            Sender::Player(player) => CommandSenderType::Player(player),
            Sender::CommandBlock(block_entity, world, _) => {
                CommandSenderType::CommandBlock((block_entity, world))
            }
            Sender::Dummy => CommandSenderType::Dummy,
        }
    }

    #[must_use]
    pub fn get_name(&self) -> String {
        self.0.to_string()
    }

    pub fn send_message(&self, text: TextComponent) {
        self.0.send_message(text);
    }

    pub fn send_system_message(&self, text: TextComponent) {
        self.0.send_message(text);
    }

    pub fn send_error(&self, text: TextComponent) {
        self.0
            .send_message(text.color(Color::Named(NamedColor::Red)));
    }

    pub fn set_success_count(&self, count: i32) {
        self.0.set_success_count(count.cast_unsigned());
    }

    #[must_use]
    pub const fn is_player(&self) -> bool {
        matches!(self.0, Sender::Player(_))
    }

    #[must_use]
    pub const fn is_console(&self) -> bool {
        matches!(self.0, Sender::Console)
    }

    #[must_use]
    pub fn as_player(&self) -> Option<Player> {
        match &self.0 {
            Sender::Player(player) => Some(player.clone()),
            _ => None,
        }
    }

    #[must_use]
    pub fn permission_level(&self) -> PermissionLevel {
        self.0.permission_lvl().into()
    }

    #[must_use]
    pub fn has_permission_level(&self, level: PermissionLevel) -> bool {
        self.0.permission_lvl() >= level.into()
    }

    /// Checks whether the sender has a permission on the server.
    #[api(blocking)]
    pub fn has_permission(&self, ctx: &HostContext<'_>, node: &str) -> HostResult<bool> {
        Ok(self.0.has_permission(ctx.require_server()?, node))
    }

    #[must_use]
    pub fn position(&self) -> Option<Position> {
        self.0.position().map(Into::into)
    }

    #[must_use]
    pub fn world(&self) -> Option<World> {
        self.0.world()
    }

    #[must_use]
    pub fn get_locale(&self) -> Locale {
        self.0.get_locale()
    }

    #[must_use]
    pub fn should_receive_feedback(&self) -> bool {
        self.0.should_receive_feedback()
    }

    #[must_use]
    pub fn should_broadcast_console_to_ops(&self) -> bool {
        self.0.should_broadcast_console_to_ops()
    }

    #[must_use]
    pub fn should_track_output(&self) -> bool {
        self.0.should_track_output()
    }
}

#[api]
#[derive(Debug)]
pub enum StringType {
    SingleWord,
    Quotable,
    Greedy,
}

#[api]
#[derive(Clone, Copy)]
pub enum SuggestionType {
    AskServer,
    AllRecipes,
    AvailableSounds,
    AvailableBiomes,
    SummonableEntities,
}

#[api]
#[derive(Clone)]
pub enum Arg {
    Simple(String),
    Msg(String),
    Bool(bool),
    Item(String),
    ItemPredicate(String),
    ResourceLocation(String),
    Block(String),
    BlockPredicate(String),
    Time(i32),
    Num(Result<Number, NotInBounds>),
    BlockPos(BlockPos),
    Pos3d((f64, f64, f64)),
    Pos2d((f64, f64)),
    Rotation((f32, bool, f32, bool)),
    Gamemode(GameMode),
    Difficulty(Difficulty),
    Players(Vec<Player>),
    Particle(String),
    TextComponent(TextComponent),
    BossbarColor(BossbarColor),
    BossbarStyle(BossbarStyle),
    SoundCategory(SoundCategory),
    DamageType(String),
    Effect(String),
    Enchantment(String),
    Advancement(String),
    EntityAnchor(EntityAnchor),
}

#[api(mirror = pumpkin_core::world::bossbar::BossbarColor)]
#[derive(Clone, Copy)]
pub enum BossbarColor {
    Pink,
    Blue,
    Red,
    Green,
    Yellow,
    Purple,
    White,
}

#[api(mirror = pumpkin_core::world::bossbar::BossbarDivisions)]
#[derive(Clone, Copy)]
pub enum BossbarStyle {
    NoDivision,
    Notches6,
    Notches10,
    Notches12,
    Notches20,
}

#[api]
#[derive(Clone, Copy)]
pub enum SoundCategory {
    Master,
    Music,
    Records,
    Weather,
    Blocks,
    Hostile,
    Neutral,
    Players,
    Ambient,
    Voice,
}

#[api(mirror = pumpkin_core::command::argument_types::entity_anchor::EntityAnchor)]
#[derive(Clone, Copy)]
pub enum EntityAnchor {
    Eyes,
    Feet,
}

#[api]
#[derive(Clone, Copy, Debug)]
pub enum Number {
    Float64(f64),
    Float32(f32),
    Int32(i32),
    Int64(i64),
}

#[api]
#[derive(Clone, Copy, Debug)]
pub enum NotInBounds {
    LowerBound((Number, Number)),
    UpperBound((Number, Number)),
}

pub struct ConsumedArgs(pub HashMap<String, Arg>);

#[api(resource)]
impl ConsumedArgs {
    #[must_use]
    pub fn get_value(&self, key: &str) -> Arg {
        self.0
            .get(key)
            .cloned()
            .unwrap_or_else(|| Arg::Simple(String::new()))
    }
}

/// The backend invokes handlers in the plugin that registered the command.
pub trait CommandCallbacks: Send + Sync {
    fn execute(
        self: Arc<Self>,
        handler_id: u32,
        server: Arc<Server>,
        context: &CommandContext,
    ) -> CommandExecutorResult;
    fn suggest(
        self: Arc<Self>,
        handler_id: u32,
        server: Arc<Server>,
        context: &CommandContext,
        builder: SuggestionsBuilder,
    ) -> Suggestions;
}

struct Handler {
    // Builders can live in the owning plugin's resource table.
    plugin: Weak<dyn CommandCallbacks>,
    server: Weak<Server>,
    id: u32,
}

impl Handler {
    fn new(ctx: &HostContext<'_>, id: u32) -> HostResult<Self> {
        let plugin = ctx
            .commands
            .as_ref()
            .and_then(Weak::upgrade)
            .ok_or("Plugin dropped")?;
        Ok(Self {
            plugin: Arc::downgrade(&plugin),
            server: Arc::downgrade(ctx.require_server()?),
            id,
        })
    }
}

impl CommandExecutor for Handler {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let (Some(plugin), Some(server)) = (self.plugin.upgrade(), self.server.upgrade()) else {
            return Err(DISPATCHER_PARSE_EXCEPTION
                .create_without_context(TextComponent::text("Command owner unavailable")));
        };
        plugin.execute(self.id, server, context)
    }
}

impl SuggestionProvider for Handler {
    fn suggest(&self, context: &CommandContext, builder: SuggestionsBuilder) -> Suggestions {
        let (Some(plugin), Some(server)) = (self.plugin.upgrade(), self.server.upgrade()) else {
            return Suggestions::empty();
        };
        plugin.suggest(self.id, server, context, builder)
    }
}

pub struct Command {
    pub(crate) names: Vec<String>,
    pub(crate) builder: CommandArgumentBuilder,
}

#[api(resource)]
impl Command {
    /// First name is primary, rest are aliases
    #[api(constructor)]
    #[must_use]
    pub fn new(names: Vec<String>, description: String) -> Self {
        let primary = names.first().cloned().unwrap_or_default();
        let builder = command(primary, description);
        Self { names, builder }
    }

    pub fn then(&mut self, node: CommandNode) {
        let builder = std::mem::replace(&mut self.builder, command("", ""));
        self.builder = builder.then(node.0.into_detached_node());
    }

    pub fn execute_with_handler_id(
        &mut self,
        ctx: &HostContext<'_>,
        handler_id: u32,
    ) -> HostResult<()> {
        let handler = Handler::new(ctx, handler_id)?;
        let builder = std::mem::replace(&mut self.builder, command("", ""));
        self.builder = builder.executes(handler);
        Ok(())
    }
}
