use std::{collections::HashMap, sync::Arc};

use pumpkin_util::text::TextComponent;

use pumpkin_core::{
    command::{
        argument_types::{
            argument_type::JavaClientArgumentType, coordinates::Coordinates,
            entity_anchor::EntityAnchor, game_profile::GameProfileResult,
        },
        context::command_context::CommandContext,
        node::attached::AttachedNode,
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
        } else if let Some(&coords) = res.downcast_ref::<Coordinates>() {
            // `block_pos`, `column_pos`, `vec2`, `vec3` and `rotation` all parse
            // to `Coordinates` and the original type cannot be detected here
            if let Some(arg) = coordinates_to_owned_arg(context, name, coords) {
                map.insert(name.clone(), arg);
            }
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

/// The Java client-side parser declared for argument `name`
fn declared_parser(context: &CommandContext, name: &str) -> Option<JavaClientArgumentType> {
    context
        .nodes
        .iter()
        .find_map(|parsed| match &context.tree[parsed.node] {
            AttachedNode::Argument(argument) if argument.meta.name == name => {
                Some(argument.meta.client_parser.clone())
            }
            _ => None,
        })
}

/// Converts a parsed `Coordinates` into the `OwnedArg` shape matching the
/// argument type it was declared as
fn coordinates_to_owned_arg(
    context: &CommandContext,
    name: &str,
    coords: Coordinates,
) -> Option<OwnedArg> {
    let source = context.source.as_ref();
    match declared_parser(context, name)? {
        JavaClientArgumentType::BlockPos => {
            let resolved: Vector3<f64> = coords.resolve(source);
            Some(OwnedArg::BlockPos(BlockPos::floored_v(resolved)))
        }
        JavaClientArgumentType::ColumnPos => {
            let resolved: Vector3<f64> = coords.resolve(source);
            let pos = BlockPos::floored_v(resolved);
            Some(OwnedArg::Pos2D(Vector2::new(
                f64::from(pos.0.x),
                f64::from(pos.0.z),
            )))
        }
        JavaClientArgumentType::Vec3 { .. } => Some(OwnedArg::Pos3D(coords.resolve(source))),
        JavaClientArgumentType::Vec2 { .. } => {
            let resolved: Vector3<f64> = coords.resolve(source);
            Some(OwnedArg::Pos2D(Vector2::new(resolved.x, resolved.z)))
        }
        JavaClientArgumentType::Rotation => {
            let rotation = coords.rotation(source);
            Some(OwnedArg::Rotation(
                rotation.x,
                coords.is_relative(Axis::X),
                rotation.y,
                coords.is_relative(Axis::Y),
            ))
        }
        _ => None,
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
    fn admitted_coordinates_use_the_declaration_after_retirement() {
        use pumpkin_core::command::{
            ArgumentType, errors::command_syntax_error::CommandSyntaxError,
            node::registration::CommandScope, string_reader::StringReader,
        };

        struct Position(Arc<CommandScope>);
        impl ArgumentType<CommandSource> for Position {
            type Item = Coordinates;

            fn parse(&self, reader: &mut StringReader) -> Result<Coordinates, CommandSyntaxError> {
                Coordinates::parse_world_integers(reader)
            }

            fn client_side_parser(&self) -> JavaClientArgumentType {
                assert!(!self.0.is_closed(), "re-entered a retired parser");
                JavaClientArgumentType::BlockPos
            }
        }

        let scope = Arc::new(CommandScope::default());
        let registry =
            pumpkin_core::command::node::registry::CommandRegistry::new(CommandDispatcher::new());
        let node = command("move", "").then(argument("pos", Position(scope.clone())));
        assert!(registry.register(&scope, &node.build(), &[], None).is_ok());
        let dispatcher = registry.load();
        let input = "move 1 2 3";
        let parsed = dispatcher.parse_input(input, &source());
        let context = parsed.context.build(input);
        drop(registry.close(&scope));
        assert!(matches!(
            build_consumed_args_from_context(&context).remove("pos"),
            Some(OwnedArg::BlockPos(pos)) if pos == BlockPos::new(1, 2, 3)
        ));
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
