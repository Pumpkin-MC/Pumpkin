use std::{collections::HashMap, sync::Arc};

use pumpkin_util::text::TextComponent;

use pumpkin_core::{
    command::{
        CommandSource,
        argument_types::{
            argument_type::{ArgumentType, JavaClientArgumentType},
            coordinates::{
                Coordinates, block_pos::BlockPosArgumentType, rotation::RotationArgumentType,
                vec2::Vec2ArgumentType, vec3::Vec3ArgumentType,
            },
            entity_anchor::EntityAnchor,
            game_profile::GameProfileResult,
        },
        context::command_context::CommandContext,
        errors::command_syntax_error::CommandSyntaxError,
        string_reader::StringReader,
        suggestion::suggestions::{Suggestions, SuggestionsBuilder},
    },
    entity::player::Player,
};
use pumpkin_util::math::{
    position::BlockPos,
    vector2::Vector2,
    vector3::{Axis, Vector3},
};

#[derive(Clone, Copy, Debug)]
pub enum Number {
    F64(f64),
    F32(f32),
    I32(i32),
    I64(i64),
}

#[derive(Clone, Copy, Debug)]
pub enum NotInBounds {
    LowerBound(Number, Number),
    UpperBound(Number, Number),
}

#[derive(Clone)]
pub enum OwnedArg {
    Entities(Vec<Arc<dyn pumpkin_core::entity::EntityBase>>),
    Entity(Arc<dyn pumpkin_core::entity::EntityBase>),
    Players(Vec<Arc<Player>>),
    GameProfiles(Vec<pumpkin_core::net::GameProfile>),
    BlockPos(pumpkin_util::math::position::BlockPos),
    Pos3D(pumpkin_util::math::vector3::Vector3<f64>),
    Pos2D(pumpkin_util::math::vector2::Vector2<f64>),
    Rotation(f32, bool, f32, bool),
    GameMode(pumpkin_util::GameMode),
    Difficulty(pumpkin_util::Difficulty),
    Item(String),
    ItemPredicate(String),
    ResourceLocation(String),
    Block(String),
    BlockPredicate(String),
    BossbarColor(pumpkin_core::world::bossbar::BossbarColor),
    BossbarStyle(pumpkin_core::world::bossbar::BossbarDivisions),
    Particle(pumpkin_data::particle::Particle),
    Msg(String),
    TextComponent(TextComponent),
    Time(i32),
    Num(Result<Number, NotInBounds>),
    Bool(bool),
    Simple(String),
    SoundCategory(pumpkin_data::sound::SoundCategory),
    DamageType(pumpkin_data::damage::DamageType),
    Effect(&'static pumpkin_data::effect::StatusEffect),
    Enchantment(&'static pumpkin_data::Enchantment),
    EntityAnchor(EntityAnchor),
    Advancement(&'static pumpkin_data::Advancement),
}

#[must_use]
pub fn build_consumed_args_from_context(context: &CommandContext) -> HashMap<String, OwnedArg> {
    let mut map = HashMap::new();
    for (name, parsed) in &context.arguments {
        let res = &parsed.result;
        if let Some(&b) = res.downcast_ref::<bool>() {
            map.insert(name.clone(), OwnedArg::Bool(b));
        } else if let Some(&i) = res.downcast_ref::<i32>() {
            map.insert(name.clone(), OwnedArg::Num(Ok(Number::I32(i))));
        } else if let Some(&i) = res.downcast_ref::<i64>() {
            map.insert(name.clone(), OwnedArg::Num(Ok(Number::I64(i))));
        } else if let Some(&f) = res.downcast_ref::<f32>() {
            map.insert(name.clone(), OwnedArg::Num(Ok(Number::F32(f))));
        } else if let Some(&f) = res.downcast_ref::<f64>() {
            map.insert(name.clone(), OwnedArg::Num(Ok(Number::F64(f))));
        } else if let Some(s) = res.downcast_ref::<String>() {
            map.insert(name.clone(), OwnedArg::Simple(s.clone()));
        } else if let Some(&pos) = res.downcast_ref::<pumpkin_util::math::position::BlockPos>() {
            map.insert(name.clone(), OwnedArg::BlockPos(pos));
        } else if let Some(&v) = res.downcast_ref::<pumpkin_util::math::vector3::Vector3<f64>>() {
            map.insert(name.clone(), OwnedArg::Pos3D(v));
        } else if let Some(&v) = res.downcast_ref::<pumpkin_util::math::vector2::Vector2<f64>>() {
            map.insert(name.clone(), OwnedArg::Pos2D(v));
        } else if let Some(&mode) = res.downcast_ref::<pumpkin_util::GameMode>() {
            map.insert(name.clone(), OwnedArg::GameMode(mode));
        } else if let Some(&diff) = res.downcast_ref::<pumpkin_util::Difficulty>() {
            map.insert(name.clone(), OwnedArg::Difficulty(diff));
        } else if let Some(t) = res.downcast_ref::<TextComponent>() {
            map.insert(name.clone(), OwnedArg::TextComponent(t.clone()));
        } else if let Some(&anchor) = res.downcast_ref::<EntityAnchor>() {
            map.insert(name.clone(), OwnedArg::EntityAnchor(anchor));
        } else if let Some(&(kind, coords)) = res.downcast_ref::<(CoordinateArgument, Coordinates)>() {
            map.insert(name.clone(), kind.resolve(&context.source, coords));
        } else if let Some(selector) =
            res.downcast_ref::<pumpkin_core::command::argument_types::entity_selector::EntitySelector>()
        {
            if let Ok(players) = selector.find_players(&context.source) {
                map.insert(name.clone(), OwnedArg::Players(players));
            } else if let Ok(entities) = selector.find_entities(&context.source) {
                map.insert(name.clone(), OwnedArg::Entities(entities));
            }
        } else if let Some(profile) = res.downcast_ref::<GameProfileResult>()
            && let Some(arg) = game_profile_to_owned_arg(context, profile)
        {
            map.insert(name.clone(), arg);
        }
    }
    map
}

// Retain the declared shape with the parsed value. An admitted command can
// outlive its registration, and redirects can change the execution source.
#[derive(Clone, Copy)]
pub(crate) enum CoordinateArgument {
    BlockPos,
    Position3d,
    Position2d,
    Rotation,
}

impl CoordinateArgument {
    fn parser(self) -> &'static dyn ArgumentType<CommandSource, Item = Coordinates> {
        match self {
            Self::BlockPos => &BlockPosArgumentType,
            Self::Position3d => &Vec3ArgumentType::Default,
            Self::Position2d => &Vec2ArgumentType::Default,
            Self::Rotation => &RotationArgumentType,
        }
    }

    fn resolve(self, source: &CommandSource, coords: Coordinates) -> OwnedArg {
        match self {
            Self::BlockPos => OwnedArg::BlockPos(BlockPos::floored_v(coords.resolve(source))),
            Self::Position3d => OwnedArg::Pos3D(coords.resolve(source)),
            Self::Position2d => {
                let pos: Vector3<f64> = coords.resolve(source);
                OwnedArg::Pos2D(Vector2::new(pos.x, pos.z))
            }
            Self::Rotation => {
                let rotation = coords.rotation(source);
                OwnedArg::Rotation(
                    rotation.x,
                    coords.is_relative(Axis::X),
                    rotation.y,
                    coords.is_relative(Axis::Y),
                )
            }
        }
    }
}

impl ArgumentType<CommandSource> for CoordinateArgument {
    type Item = (Self, Coordinates);

    fn parse(&self, reader: &mut StringReader) -> Result<Self::Item, CommandSyntaxError> {
        self.parser().parse(reader).map(|coords| (*self, coords))
    }

    fn client_side_parser(&self) -> JavaClientArgumentType {
        self.parser().client_side_parser()
    }

    fn list_suggestions(
        &self,
        context: &CommandContext,
        builder: SuggestionsBuilder,
    ) -> Suggestions {
        self.parser().list_suggestions(context, builder)
    }

    fn examples(&self) -> Vec<String> {
        self.parser().examples()
    }
}

/// Converts a parsed `game_profile` argument: a typed name or UUID is passed
/// on as text, a selector resolves to the online players it matches
fn game_profile_to_owned_arg(
    context: &CommandContext,
    profile: &GameProfileResult,
) -> Option<OwnedArg> {
    match profile {
        GameProfileResult::Name(name) => Some(OwnedArg::Simple(name.clone())),
        GameProfileResult::Uuid(uuid) => Some(OwnedArg::Simple(uuid.to_string())),
        GameProfileResult::Selector(selector) => selector
            .find_players(&context.source)
            .ok()
            .map(OwnedArg::Players),
    }
}

pub struct ConsumedArgsResource {
    pub provider: HashMap<String, OwnedArg>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_core::command::{
        CommandDispatcher, CommandSender, CommandSource,
        argument_builder::{ArgumentBuilder, argument, command},
        argument_types::game_profile::GameProfileArgumentType,
        source::ResultValueTaker,
    };

    /// A source without server, world or entity
    fn source() -> Arc<CommandSource> {
        Arc::new(CommandSource {
            output: CommandSender::Dummy,
            world: None,
            entity: None,
            position: Vector3::default(),
            rotation: Vector2::default(),
            name: String::new(),
            display_name: TextComponent::empty(),
            server: None,
            silent: false,
            command_result_taker: ResultValueTaker(Vec::new()),
            entity_anchor: EntityAnchor::Feet,
        })
    }

    fn consumed(input: &str) -> Option<OwnedArg> {
        let mut dispatcher = CommandDispatcher::new();
        dispatcher
            .register(command("profile", "").then(argument("target", GameProfileArgumentType)));
        let parsed = dispatcher.parse_input(input, &source());
        build_consumed_args_from_context(&parsed.context.build(input)).remove("target")
    }

    #[test]
    fn admitted_command_keeps_relative_coordinates_after_retirement() {
        use pumpkin_core::command::node::{
            CommandExecutor, CommandExecutorResult, registration::CommandScope,
        };

        struct Execute(Arc<CommandScope>);
        impl CommandExecutor for Execute {
            fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
                self.0.close();
                let args = build_consumed_args_from_context(context);
                assert!(
                    matches!(args.get("pos"), Some(OwnedArg::BlockPos(pos)) if pos.0 == Vector3::new(9, 64, 3))
                );
                Ok(1)
            }
        }

        let scope = Arc::new(CommandScope::default());
        let mut dispatcher = CommandDispatcher::new();
        let node = command("place", "")
            .then(argument("pos", CoordinateArgument::BlockPos).executes(Execute(scope.clone())));
        dispatcher
            .register_owned(&scope, node.build(), &[], None)
            .unwrap();
        let mut sender = source();
        Arc::make_mut(&mut sender).position = Vector3::new(10.5, 64.0, 0.0);
        assert_eq!(dispatcher.execute_input("place ~-1 ~ 3", &sender), Ok(1));
    }

    #[test]
    fn game_profile_arguments_reach_plugins() {
        assert!(
            matches!(consumed("profile Notch"), Some(OwnedArg::Simple(name)) if name == "Notch")
        );

        let uuid = "069a79f4-44e9-4726-a5be-fca90e38aaf5";
        assert!(
            matches!(consumed(&format!("profile {uuid}")), Some(OwnedArg::Simple(text)) if text == uuid)
        );
    }
}
