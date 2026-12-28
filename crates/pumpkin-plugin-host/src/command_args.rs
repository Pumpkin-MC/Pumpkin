use std::{collections::HashMap, sync::Arc};

use crate::command::{Arg, ConsumedArgs, Number};
use pumpkin_core::{
    command::{
        argument_types::{
            argument_type::JavaClientArgumentType as Parser,
            coordinates::{Coordinates, angle::Angle},
            entity::EntityArgumentType,
            entity_anchor::EntityAnchor,
            game_profile::GameProfileResult,
            resource::{
                DAMAGE_TYPE_REGISTRY, ENCHANTMENT_REGISTRY, MOB_EFFECT_REGISTRY, ResourceArgument,
            },
            resource_key::ADVANCEMENT_REGISTRY,
            resource_or_tag::ResourceOrTag,
        },
        context::command_context::CommandContext,
        errors::command_syntax_error::CommandSyntaxError,
        node::attached::AttachedNode,
    },
    entity::player::Player,
};
use pumpkin_util::{
    Difficulty, GameMode,
    identifier::Identifier,
    math::{position::BlockPos, vector3::Axis},
    resource::ResourceKey,
    text::TextComponent,
};

/// Use the declared parser to distinguish values with the same Rust representation,
/// such as time and integers. Retain the original spelling for compound arguments.
pub fn build_consumed_args_from_context(
    context: &CommandContext,
) -> Result<ConsumedArgs, CommandSyntaxError> {
    let source = context.source.as_ref();
    let mut values = HashMap::with_capacity(context.arguments.len());
    let mut entities = HashMap::new();
    for parsed in &context.nodes {
        let AttachedNode::Argument(node) = &context.tree[parsed.node] else {
            continue;
        };
        let name = node.meta.name.as_ref();
        let Some(argument) = context.arguments.get(name) else {
            continue;
        };
        // A later occurrence of the same argument name shadows an earlier one.
        if argument.range != parsed.range {
            continue;
        }
        let raw = || argument.range.substring_slice(&context.input).to_owned();
        let parser = &node.meta.client_parser;
        let value = match parser {
            Parser::Entity { flags } if flags & Parser::ENTITY_FLAG_PLAYERS_ONLY != 0 => {
                Arg::Players(EntityArgumentType::get_optional_players(context, name)?)
            }
            Parser::Entity { flags } => {
                let targets = if flags & Parser::ENTITY_FLAG_ONLY_SINGLE != 0 {
                    vec![EntityArgumentType::get_entity(context, name)?]
                } else {
                    EntityArgumentType::get_optional_entities(context, name)?
                };
                // Keep get-value compatible for player selectors. get-entities always
                // exposes the full target set, including mixed player and mob lists.
                let players = targets
                    .iter()
                    .map(|target| Arc::downcast::<Player>(target.clone()).ok())
                    .collect::<Option<Vec<_>>>();
                entities.insert(name.to_owned(), targets);
                players.map_or_else(|| Arg::Simple(raw()), Arg::Players)
            }
            Parser::GameProfile => match context.get_argument::<GameProfileResult>(name)? {
                GameProfileResult::Name(name) => Arg::Simple(name.clone()),
                GameProfileResult::Uuid(uuid) => Arg::Simple(uuid.to_string()),
                GameProfileResult::Selector(selector) => {
                    Arg::Players(selector.find_players(source)?)
                }
            },
            Parser::BlockPos
            | Parser::ColumnPos
            | Parser::Vec3 { .. }
            | Parser::Vec2 { .. }
            | Parser::Rotation => {
                coordinate_arg(parser, context.get_argument::<Coordinates>(name)?, context)
            }
            Parser::BlockState => Arg::Block(raw()),
            Parser::BlockPredicate => Arg::BlockPredicate(raw()),
            Parser::ItemStack => Arg::Item(raw()),
            Parser::ItemPredicate => Arg::ItemPredicate(raw()),
            Parser::Time { .. } => Arg::Time(*context.get_argument::<i32>(name)?),
            Parser::Message => Arg::Msg(raw()),
            Parser::Particle => Arg::Particle(raw()),
            Parser::Angle => Arg::Num(Ok(Number::Float32(
                context.get_argument::<Angle>(name)?.get_angle(source),
            ))),
            Parser::Resource { identifier } if identifier == DAMAGE_TYPE_REGISTRY => {
                Arg::DamageType(resource_location(argument.result.as_ref(), raw))
            }
            Parser::Resource { identifier } if identifier == ENCHANTMENT_REGISTRY => {
                Arg::Enchantment(resource_location(argument.result.as_ref(), raw))
            }
            Parser::ResourceKey { identifier } if identifier == ADVANCEMENT_REGISTRY => {
                Arg::Advancement(resource_location(argument.result.as_ref(), raw))
            }
            Parser::Resource { identifier } if identifier == MOB_EFFECT_REGISTRY => Arg::Effect(
                ResourceArgument::get_mob_effect(context, name)?
                    .minecraft_name
                    .to_string(),
            ),
            Parser::Resource { .. }
            | Parser::ResourceKey { .. }
            | Parser::ResourceLocation
            | Parser::ResourceOrTag { .. }
            | Parser::ResourceOrTagKey { .. }
            | Parser::Dimension => {
                Arg::ResourceLocation(resource_location(argument.result.as_ref(), raw))
            }
            _ => simple_arg(argument.result.as_ref(), raw),
        };
        values.insert(name.to_owned(), value);
    }
    Ok(ConsumedArgs {
        values,
        entities,
        context: crate::command::CommandContext::from_source(source, context.input.clone()),
    })
}

fn resource_location(value: &dyn std::any::Any, raw: impl FnOnce() -> String) -> String {
    if let Some(tag) = value.downcast_ref::<ResourceOrTag>() {
        return tag.printable();
    }
    if let Some(key) = value.downcast_ref::<ResourceKey>() {
        return key.identifier.to_string();
    }
    if let Some(id) = value.downcast_ref::<Identifier>() {
        return id.to_string();
    }
    let raw = raw();
    raw.parse::<Identifier>().map_or(raw, |id| id.to_string())
}

fn coordinate_arg(parser: &Parser, coords: &Coordinates, context: &CommandContext) -> Arg {
    let source = context.source.as_ref();
    match parser {
        Parser::BlockPos => Arg::BlockPos(BlockPos::floored_v(coords.resolve(source)).into()),
        Parser::ColumnPos => {
            let pos = BlockPos::floored_v(coords.resolve(source));
            Arg::Pos2d((f64::from(pos.0.x), f64::from(pos.0.z)))
        }
        Parser::Rotation => {
            let rotation = coords.rotation(source);
            Arg::Rotation((
                rotation.x,
                coords.is_relative(Axis::X),
                rotation.y,
                coords.is_relative(Axis::Y),
            ))
        }
        Parser::Vec2 { .. } => {
            let pos = coords.resolve(source);
            Arg::Pos2d((pos.x, pos.z))
        }
        _ => Arg::Pos3d(coords.resolve(source).into()),
    }
}

fn simple_arg(res: &dyn std::any::Any, raw: impl FnOnce() -> String) -> Arg {
    if let Some(&value) = res.downcast_ref::<bool>() {
        Arg::Bool(value)
    } else if let Some(&value) = res.downcast_ref::<i32>() {
        Arg::Num(Ok(Number::Int32(value)))
    } else if let Some(&value) = res.downcast_ref::<i64>() {
        Arg::Num(Ok(Number::Int64(value)))
    } else if let Some(&value) = res.downcast_ref::<f32>() {
        Arg::Num(Ok(Number::Float32(value)))
    } else if let Some(&value) = res.downcast_ref::<f64>() {
        Arg::Num(Ok(Number::Float64(value)))
    } else if let Some(value) = res.downcast_ref::<String>() {
        Arg::Simple(value.clone())
    } else if let Some(&mode) = res.downcast_ref::<GameMode>() {
        Arg::Gamemode(mode)
    } else if let Some(&difficulty) = res.downcast_ref::<Difficulty>() {
        Arg::Difficulty(difficulty)
    } else if let Some(text) = res.downcast_ref::<TextComponent>() {
        Arg::TextComponent(text.clone())
    } else if let Some(&anchor) = res.downcast_ref::<EntityAnchor>() {
        Arg::EntityAnchor(anchor.into())
    } else {
        Arg::Simple(raw())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::{ArgumentType, Command, CommandNode};
    use pumpkin_core::command::{
        CommandDispatcher, CommandSender, CommandSource, argument_builder::ArgumentBuilder,
        source::ResultValueTaker,
    };
    use pumpkin_util::math::{vector2::Vector2, vector3::Vector3};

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

    fn consumed(kind: ArgumentType, value: &str) -> Option<ConsumedArgs> {
        let mut dispatcher = CommandDispatcher::new();
        let mut command = Command::new(vec!["probe".into()], String::new());
        command.then(CommandNode::argument("target".into(), kind).ok()?);
        dispatcher.register(command.builder.build());
        let input = format!("probe {value}");
        let parsed = dispatcher.parse_input(&input, &source());
        build_consumed_args_from_context(&parsed.context.build(&input)).ok()
    }

    #[test]
    fn admitted_coordinates_use_the_declaration_after_retirement() {
        use pumpkin_core::command::{
            ArgumentType as CoreArgumentType,
            argument_builder::{argument, command},
            node::registration::CommandScope,
            string_reader::StringReader,
        };

        struct Position(Arc<CommandScope>);
        impl CoreArgumentType<CommandSource> for Position {
            type Item = Coordinates;

            fn parse(&self, reader: &mut StringReader) -> Result<Coordinates, CommandSyntaxError> {
                Coordinates::parse_world_integers(reader)
            }

            fn client_side_parser(&self) -> Parser {
                assert!(!self.0.is_closed(), "re-entered a retired parser");
                Parser::BlockPos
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
            build_consumed_args_from_context(&context).ok().and_then(|args| args.try_get_value("pos")),
            Some(Arg::BlockPos(pos)) if BlockPos::from(pos) == BlockPos::new(1, 2, 3)
        ));
    }

    #[test]
    fn game_profile_arguments_reach_plugins() {
        for value in ["Notch", "069a79f4-44e9-4726-a5be-fca90e38aaf5"] {
            let profile = consumed(ArgumentType::GameProfile, value);
            assert!(
                matches!(profile.and_then(|args| args.try_get_value("target")), Some(Arg::Simple(text)) if text == value)
            );
        }
    }

    #[test]
    fn typed_lookup_keeps_legacy_time_and_difficulty_representations() -> Result<(), &'static str> {
        let time = consumed(ArgumentType::Time(None), "2s").ok_or("time")?;
        assert!(matches!(time.try_get_value("target"), Some(Arg::Time(40))));
        assert!(matches!(
            time.get_value("target"),
            Arg::Num(Ok(Number::Int32(40)))
        ));
        let difficulty = consumed(ArgumentType::Difficulty, "easy").ok_or("difficulty")?;
        assert!(matches!(
            difficulty.try_get_value("target"),
            Some(Arg::Difficulty(Difficulty::Easy))
        ));
        assert!(matches!(difficulty.get_value("target"), Arg::Simple(value) if value == "easy"));
        Ok(())
    }

    #[test]
    fn registry_lookup_checks_the_full_identifier() {
        let item = |id| {
            consumed(ArgumentType::Resource("minecraft:item".into()), id)
                .and_then(|args| args.try_get_value("target"))
        };
        assert!(
            matches!(item("stone"), Some(Arg::ResourceLocation(value)) if value == "minecraft:stone")
        );
        assert!(item("unknown_item").is_none());
        assert!(item("plugin:stone").is_none());
        assert!(
            consumed(ArgumentType::MobEffect, "plugin:speed")
                .and_then(|args| args.try_get_value("target"))
                .is_none()
        );
    }
}
