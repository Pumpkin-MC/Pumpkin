use crate::command_args;

use crate::{HostContext, HostResult};
use pumpkin_core::{
    command::{
        CommandSender as Sender, CommandSource,
        argument_builder::{
            ArgumentBuilder, CommandArgumentBuilder, LiteralArgumentBuilder,
            RequiredArgumentBuilder, argument, command, literal,
        },
        argument_types::{
            argument_type::{ArgumentType as Parser, JavaClientArgumentType as ClientParser},
            block::BlockArgumentType,
            block_predicate::BlockPredicateArgumentType,
            client_parsed::MessageArgumentType,
            component::ComponentArgumentType,
            coordinates::{
                angle::AngleArgumentType, block_pos::BlockPosArgumentType,
                column_pos::ColumnPosArgumentType, rotation::RotationArgumentType,
                swizzle::SwizzleArgumentType, vec2::Vec2ArgumentType, vec3::Vec3ArgumentType,
            },
            core::{
                bool::BoolArgumentType, double::DoubleArgumentType, float::FloatArgumentType,
                integer::IntegerArgumentType, long::LongArgumentType, string::StringArgumentType,
            },
            entity::EntityArgumentType,
            entity_anchor::EntityAnchorArgumentType,
            function::FunctionArgumentType,
            game_profile::GameProfileArgumentType,
            gamemode::GameModeArgumentType,
            identifier::IdentifierArgumentType,
            item::ItemStackArgumentType,
            item_predicate::ItemPredicateArgumentType,
            nbt::{NbtCompoundArgumentType, NbtTagArgumentType},
            nbt_path::NbtPathArgumentType,
            objective::{ObjectiveArgumentType, ObjectiveCriterionArgument},
            operation::OperationArgumentType,
            particle::ParticleArgumentType,
            range::{FloatRangeArgumentType, IntRangeArgumentType},
            registry::RegistryArgument,
            registry_id::RegistryIdArgumentType,
            resource::{ENCHANTMENT_ARGUMENT, MOB_EFFECT_ARGUMENT, ResourceArgument},
            resource_key::{DIMENSION_REGISTRY, ResourceKeyArgument},
            resource_or_tag::ResourceOrTagKeyArgument,
            score_holder::ScoreHolderArgumentType,
            slot::SlotArgumentType,
            style::StyleArgumentType,
            team::TeamArgumentType,
            team_color::TeamColorArgumentType,
            time::TimeArgumentType,
            uuid::UuidArgumentType,
        },
        commands::ScoreboardSlotArgument,
        context::command_context::CommandContext as CoreCommandContext,
        errors::command_syntax_error::CommandSyntaxError,
        errors::error_types::DISPATCHER_PARSE_EXCEPTION,
        node::{CommandExecutor, CommandExecutorResult, detached::DetachedNode},
        string_reader::StringReader,
        suggestion::{
            provider::SuggestionProvider,
            suggestions::{Suggestions, SuggestionsBuilder},
        },
    },
    server::Server,
};
use pumpkin_macros::api;
use pumpkin_protocol::java::client::play::SuggestionProviders;
use pumpkin_util::identifier::Identifier;
use pumpkin_util::text::color::{Color, NamedColor};
use ref_cast::RefCast;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock, PoisonError, Weak},
    time::Instant,
};

pub const API_SINCE: &str = "0.1.0";
pub const API_REEXPORTS: &[&str] = &["item-stack.item-stack", "server.server"];

#[api(import = "world")]
pub type Entity = crate::world::Entity;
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
#[api(name = "command-node")]
pub type OwnedCommandNode = CommandNode;

fn registry(value: &str) -> Result<Identifier, String> {
    Identifier::parse(value).map_err(|_| format!("Invalid registry identifier: {value}"))
}

struct ChoiceArgument {
    values: Vec<String>,
    parser: ClientParser,
}

impl Parser<CommandSource> for ChoiceArgument {
    type Item = String;

    fn parse(&self, reader: &mut StringReader) -> Result<String, CommandSyntaxError> {
        let start = reader.cursor();
        let value = reader.read_unquoted_string();
        if self.values.contains(&value) {
            Ok(value)
        } else {
            reader.set_cursor(start);
            Err(DISPATCHER_PARSE_EXCEPTION.create(reader, TextComponent::text(value)))
        }
    }

    fn choices(&self) -> Option<&[String]> {
        Some(&self.values)
    }

    fn client_side_parser(&self) -> ClientParser {
        self.parser.clone()
    }

    fn override_suggestion_providers(&self) -> Option<SuggestionProviders> {
        Some(SuggestionProviders::AskServer)
    }

    fn list_suggestions(&self, _: &CoreCommandContext, builder: SuggestionsBuilder) -> Suggestions {
        builder
            .filter_and_suggest_iter(self.values.iter().cloned())
            .build()
    }
}

impl From<StringType> for StringArgumentType {
    fn from(kind: StringType) -> Self {
        match kind {
            StringType::SingleWord => Self::SingleWord,
            StringType::Quotable => Self::QuotablePhrase,
            StringType::Greedy => Self::GreedyPhrase,
        }
    }
}

struct CustomArgument {
    name: String,
    kind: StringArgumentType,
    handler: Handler,
}

impl Parser<CommandSource> for CustomArgument {
    type Item = String;

    fn parse(&self, reader: &mut StringReader) -> Result<String, CommandSyntaxError> {
        Parser::<CommandSource>::parse(&self.kind, reader)
    }

    fn parse_with_source(
        &self,
        reader: &mut StringReader,
        source: &CommandSource,
    ) -> Result<String, CommandSyntaxError> {
        let start = reader.cursor();
        let value = self.parse(reader)?;
        let mut args = ConsumedArgs::empty(source, reader.string().to_owned());
        args.values
            .insert(self.name.clone(), Arg::Simple(value.clone()));
        match self.handler.call(source, args, "validate") {
            Ok(result) if result > 0 => Ok(value),
            result => {
                reader.set_cursor(start);
                if let Err(error) = result {
                    Err(CommandSyntaxError::create(
                        error.error_type,
                        error.message,
                        reader,
                    ))
                } else {
                    Err(DISPATCHER_PARSE_EXCEPTION.create(reader, TextComponent::text(value)))
                }
            }
        }
    }

    fn client_side_parser(&self) -> ClientParser {
        Parser::<CommandSource>::client_side_parser(&self.kind)
    }
}

struct DifficultyArgument;

impl DifficultyArgument {
    fn choice_values() -> &'static [String] {
        static VALUES: std::sync::LazyLock<[String; 4]> = std::sync::LazyLock::new(|| {
            [
                Difficulty::Peaceful,
                Difficulty::Easy,
                Difficulty::Normal,
                Difficulty::Hard,
            ]
            .map(|difficulty| difficulty.name().to_owned())
        });
        VALUES.as_slice()
    }
}

impl Parser<CommandSource> for DifficultyArgument {
    type Item = Difficulty;

    fn parse(&self, reader: &mut StringReader) -> Result<Difficulty, CommandSyntaxError> {
        let start = reader.cursor();
        let value = reader.read_unquoted_string();
        value.parse().map_err(|_| {
            reader.set_cursor(start);
            DISPATCHER_PARSE_EXCEPTION.create(reader, TextComponent::text(value))
        })
    }

    fn client_side_parser(&self) -> ClientParser {
        Parser::<CommandSource>::client_side_parser(&StringArgumentType::SingleWord)
    }

    fn choices(&self) -> Option<&[String]> {
        Some(Self::choice_values())
    }

    fn override_suggestion_providers(&self) -> Option<SuggestionProviders> {
        Some(SuggestionProviders::AskServer)
    }

    fn list_suggestions(&self, _: &CoreCommandContext, builder: SuggestionsBuilder) -> Suggestions {
        builder
            .filter_and_suggest_iter(Self::choice_values().iter().map(String::as_str))
            .build()
    }
}

#[api(resource)]
impl CommandNode {
    #[must_use]
    pub fn literal(name: String) -> Self {
        Self(Node::Literal(literal(name)))
    }

    #[expect(
        clippy::too_many_lines,
        reason = "Keep the complete WIT argument to parser mapping exhaustive"
    )]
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
            ArgumentType::String(st) => {
                Node::Argument(argument(name, StringArgumentType::from(st)))
            }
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
            ArgumentType::ResourceLocation => {
                Node::Argument(argument(name, IdentifierArgumentType))
            }
            ArgumentType::Resource(key) => {
                let id = registry(&key)?;
                // Enchantments may be supplied by a datapack in addition to the built-in set.
                if let Some(parser) = ResourceArgument::for_registry(&id)
                    && parser.0 != ENCHANTMENT_ARGUMENT.0
                {
                    Node::Argument(argument(name, parser.clone()))
                } else {
                    Node::Argument(argument(
                        name,
                        RegistryArgument {
                            key: ResourceOrTagKeyArgument(id),
                            allow_tags: false,
                        },
                    ))
                }
            }
            ArgumentType::ResourceKey(key) => Node::Argument(argument(
                name,
                RegistryIdArgumentType::resource_key(registry(&key)?),
            )),
            ArgumentType::ResourceOrTag(key) => Node::Argument(argument(
                name,
                RegistryArgument {
                    key: ResourceOrTagKeyArgument(registry(&key)?),
                    allow_tags: true,
                },
            )),
            ArgumentType::ResourceOrTagKey(key) => {
                Node::Argument(argument(name, ResourceOrTagKeyArgument(registry(&key)?)))
            }
            ArgumentType::ColumnPos => Node::Argument(argument(name, ColumnPosArgumentType)),
            ArgumentType::Color => Node::Argument(argument(name, TeamColorArgumentType)),
            ArgumentType::Style => Node::Argument(argument(name, StyleArgumentType)),
            ArgumentType::Message => Node::Argument(argument(name, MessageArgumentType)),
            ArgumentType::NbtCompoundTag => Node::Argument(argument(name, NbtCompoundArgumentType)),
            ArgumentType::NbtTag => Node::Argument(argument(name, NbtTagArgumentType)),
            ArgumentType::NbtPath => Node::Argument(argument(name, NbtPathArgumentType)),
            ArgumentType::Objective => Node::Argument(argument(name, ObjectiveArgumentType)),
            ArgumentType::ObjectiveCriteria => {
                Node::Argument(argument(name, ObjectiveCriterionArgument))
            }
            ArgumentType::Operation => Node::Argument(argument(name, OperationArgumentType)),
            ArgumentType::Particle => Node::Argument(argument(name, ParticleArgumentType)),
            ArgumentType::Angle => Node::Argument(argument(name, AngleArgumentType)),
            ArgumentType::ScoreboardSlot => Node::Argument(argument(name, ScoreboardSlotArgument)),
            ArgumentType::ScoreHolder(multiple) => Node::Argument(argument(
                name,
                if multiple {
                    ScoreHolderArgumentType::Multiple
                } else {
                    ScoreHolderArgumentType::Single
                },
            )),
            ArgumentType::Swizzle => Node::Argument(argument(name, SwizzleArgumentType)),
            ArgumentType::Team => Node::Argument(argument(name, TeamArgumentType)),
            ArgumentType::ItemSlot => Node::Argument(argument(name, SlotArgumentType)),
            ArgumentType::MobEffect => Node::Argument(argument(name, MOB_EFFECT_ARGUMENT.clone())),
            ArgumentType::Function => Node::Argument(argument(name, FunctionArgumentType)),
            ArgumentType::IntRange => Node::Argument(argument(name, IntRangeArgumentType)),
            ArgumentType::FloatRange => Node::Argument(argument(name, FloatRangeArgumentType)),
            ArgumentType::Dimension => {
                Node::Argument(argument(name, ResourceKeyArgument(DIMENSION_REGISTRY)))
            }
            ArgumentType::TemplateMirror => Node::Argument(argument(
                name,
                ChoiceArgument {
                    values: ["none", "left_right", "front_back"]
                        .map(String::from)
                        .into(),
                    parser: ClientParser::TemplateMirror,
                },
            )),
            ArgumentType::TemplateRotation => Node::Argument(argument(
                name,
                ChoiceArgument {
                    values: [
                        "none",
                        "clockwise_90",
                        "clockwise_180",
                        "counterclockwise_90",
                    ]
                    .map(String::from)
                    .into(),
                    parser: ClientParser::TemplateRotation,
                },
            )),
            ArgumentType::Uuid => Node::Argument(argument(name, UuidArgumentType)),
            ArgumentType::EntityAnchor => Node::Argument(argument(name, EntityAnchorArgumentType)),
            ArgumentType::Gamemode => Node::Argument(argument(name, GameModeArgumentType)),
            ArgumentType::Difficulty => Node::Argument(argument(name, DifficultyArgument)),
            ArgumentType::Time(min) => {
                Node::Argument(argument(name, TimeArgumentType::new(min.unwrap_or(0))))
            }
        };

        Ok(Self(node))
    }

    /// Validates a string argument with handle-command before execution. The handler receives
    /// the parsed string under name and returns a positive value to accept it or an error.
    #[api(since = "0.3.0")]
    pub fn custom_with_handler_id(
        ctx: &HostContext<'_>,
        name: String,
        kind: StringType,
        handler_id: u32,
    ) -> HostResult<Self> {
        let parser = CustomArgument {
            name: name.clone(),
            kind: kind.into(),
            handler: Handler::new(ctx, handler_id)?,
        };
        Ok(Self(Node::Argument(argument(name, parser))))
    }

    /// A single-word argument validated and suggested by the host.
    #[expect(
        clippy::use_self,
        reason = "The API compiler requires an explicit owned handle for a fallible resource allocation"
    )]
    #[api(since = "0.3.0", guest_allocation_error)]
    pub fn choices(name: String, values: Vec<String>) -> Result<OwnedCommandNode, String> {
        if values.is_empty()
            || values.iter().any(|v| {
                v.is_empty() || !v.chars().all(StringReader::is_allowed_in_unquoted_string)
            })
        {
            return Err("Choices must be non-empty unquoted words".to_owned());
        }
        let mut values = values;
        let mut seen = std::collections::HashSet::with_capacity(values.len());
        values.retain(|value| seen.insert(value.clone()));
        Ok(Self(Node::Argument(argument(
            name,
            ChoiceArgument {
                values,
                parser: Parser::<CommandSource>::client_side_parser(
                    &StringArgumentType::SingleWord,
                ),
            },
        ))))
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

    /// Java handles literal completion locally. Literal providers run only when the
    /// request reaches the server. For dynamic Java completions use an argument.
    pub fn suggest_with_handler_id(
        &mut self,
        ctx: &HostContext<'_>,
        handler_id: u32,
    ) -> HostResult<()> {
        let mut handler = Handler::new(ctx, handler_id)?;
        handler.suggestion = true;
        self.0 = self.take().suggests(handler);
        Ok(())
    }

    /// Calls handle-command with no arguments. A positive result permits use.
    /// The context includes the input during parsing and an empty input when listing commands.
    /// Keep predicates side-effect free. Prefer require-permission for permission checks.
    pub fn require_with_handler_id(
        &mut self,
        ctx: &HostContext<'_>,
        handler_id: u32,
    ) -> HostResult<()> {
        let handler = Handler::new(ctx, handler_id)?;
        self.0 = self
            .take()
            .requires(pumpkin_core::command::node::Requirement::with_input(
                move |source: &CommandSource, input: &str| {
                    handler
                        .call(
                            source,
                            ConsumedArgs::empty(source, input.to_owned()),
                            "requirement",
                        )
                        .is_ok_and(|value| value > 0)
                },
            ));
        Ok(())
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
    fn requires(self, permission: impl Into<pumpkin_core::command::node::Requirement>) -> Self {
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
            Self::Literal(b) => Self::Literal(b.suggests(provider)),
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

/// The effective execution context after redirects such as /execute as and at.
/// The command sender remains the original output recipient.
#[api(since = "0.3.0")]
#[derive(Clone)]
pub struct CommandContext {
    pub input: String,
    pub executor: Option<Entity>,
    pub world: Option<World>,
    pub position: Position,
    pub rotation: (f32, f32),
    pub anchor: EntityAnchor,
    pub silent: bool,
}

impl CommandContext {
    pub(crate) fn from_source(source: &CommandSource, input: String) -> Self {
        Self {
            input,
            executor: source.entity.clone(),
            world: source.world.clone(),
            position: source.position.into(),
            rotation: (source.rotation.x, source.rotation.y),
            anchor: source.entity_anchor.into(),
            silent: source.silent,
        }
    }
}

pub struct ConsumedArgs {
    pub values: HashMap<String, Arg>,
    pub entities: HashMap<String, Vec<Entity>>,
    pub context: CommandContext,
}

impl ConsumedArgs {
    fn empty(source: &CommandSource, input: String) -> Self {
        Self {
            values: HashMap::new(),
            entities: HashMap::new(),
            context: CommandContext::from_source(source, input),
        }
    }
}

#[api(resource)]
impl ConsumedArgs {
    #[must_use]
    pub fn get_value(&self, key: &str) -> Arg {
        match self.try_get_value(key) {
            // Keep the representations consumed by plugins built before the typed lookup.
            Some(Arg::Time(ticks)) => Arg::Num(Ok(Number::Int32(ticks))),
            Some(Arg::Difficulty(value)) => Arg::Simple(value.name().to_owned()),
            Some(value) => value,
            None => Arg::Simple(String::new()),
        }
    }

    /// Distinguishes a missing argument from an empty string.
    #[api(since = "0.3.0")]
    #[must_use]
    pub fn try_get_value(&self, key: &str) -> Option<Arg> {
        self.values.get(key).cloned()
    }

    /// Returns the resolved targets of an entity or entities argument, including non-players.
    #[api(since = "0.3.0")]
    #[must_use]
    pub fn get_entities(&self, key: &str) -> Option<Vec<Entity>> {
        self.entities.get(key).cloned()
    }

    #[api(since = "0.3.0")]
    #[must_use]
    pub fn context(&self) -> CommandContext {
        self.context.clone()
    }
}

/// Older guests do not collect callbacks. Only allocate a queue for SDKs opting in.
pub type ReleasedHandlers = OnceLock<Mutex<Vec<(u32, bool)>>>;

/// Opt into handler cleanup before registering callbacks.
///
/// Each pair contains the ID and a flag indicating a suggestion handler.
/// Use a fresh ID for each attachment.
/// Collection waits until every dispatcher snapshot has released the handler.
#[api(since = "0.3.0")]
pub fn take_released_handlers(ctx: &HostContext<'_>) -> Vec<(u32, bool)> {
    let Some(plugin) = ctx.commands.as_ref().and_then(Weak::upgrade) else {
        return Vec::new();
    };
    let queue = plugin.released_handlers().get_or_init(Mutex::default);
    std::mem::take(&mut *queue.lock().unwrap_or_else(PoisonError::into_inner))
}

/// The backend invokes handlers in the plugin that registered the command.
pub trait CommandCallbacks: Send + Sync {
    fn released_handlers(&self) -> &ReleasedHandlers;

    fn execute(
        self: Arc<Self>,
        handler_id: u32,
        server: Arc<Server>,
        sender: Sender,
        args: ConsumedArgs,
    ) -> CommandExecutorResult;
    fn suggest(
        self: Arc<Self>,
        handler_id: u32,
        server: Arc<Server>,
        context: &CoreCommandContext,
        builder: SuggestionsBuilder,
    ) -> Suggestions;
}

struct Handler {
    // Builders can live in the owning plugin's resource table.
    plugin: Weak<dyn CommandCallbacks>,
    server: Weak<Server>,
    owner: String,
    id: u32,
    suggestion: bool,
}

impl Drop for Handler {
    fn drop(&mut self) {
        if let Some(plugin) = self.plugin.upgrade()
            && let Some(queue) = plugin.released_handlers().get()
        {
            queue
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push((self.id, self.suggestion));
        }
    }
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
            owner: ctx.name.unwrap_or_default().to_owned(),
            id,
            suggestion: false,
        })
    }

    fn timed<R>(&self, operation: &'static str, invoke: impl FnOnce() -> R) -> R {
        if !tracing::enabled!(target: "pumpkin::plugin::commands", tracing::Level::DEBUG) {
            return invoke();
        }
        let start = Instant::now();
        let result = invoke();
        tracing::debug!(target: "pumpkin::plugin::commands", plugin = %self.owner, handler = self.id, operation, elapsed_us = start.elapsed().as_micros(), "Command callback");
        result
    }

    fn call(
        &self,
        source: &CommandSource,
        args: ConsumedArgs,
        operation: &'static str,
    ) -> CommandExecutorResult {
        let (Some(plugin), Some(server)) = (self.plugin.upgrade(), self.server.upgrade()) else {
            return Err(DISPATCHER_PARSE_EXCEPTION
                .create_without_context(TextComponent::text("Command owner unavailable")));
        };
        self.timed(operation, || {
            plugin.execute(self.id, server, source.output.clone(), args)
        })
    }
}

impl CommandExecutor for Handler {
    fn execute(&self, context: &CoreCommandContext) -> CommandExecutorResult {
        self.call(
            &context.source,
            command_args::build_consumed_args_from_context(context)?,
            "execute",
        )
    }
}

impl SuggestionProvider for Handler {
    fn suggest(&self, context: &CoreCommandContext, builder: SuggestionsBuilder) -> Suggestions {
        let (Some(plugin), Some(server)) = (self.plugin.upgrade(), self.server.upgrade()) else {
            return Suggestions::empty();
        };
        self.timed("suggest", || {
            plugin.suggest(self.id, server, context, builder)
        })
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
