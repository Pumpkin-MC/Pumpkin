use crate::command::argument_builder::{ArgumentBuilder, argument, command, literal};
use crate::command::argument_types::block::BlockArgumentType;
use crate::command::argument_types::core::bool::BoolArgumentType;
use crate::command::argument_types::core::integer::IntegerArgumentType;
use crate::command::context::command_context::CommandContext;
use crate::command::context::command_source::CommandSource;
use crate::command::errors::command_syntax_error::CommandSyntaxError;
use crate::command::node::dispatcher::CommandDispatcher;
use crate::command::node::{CommandExecutor, CommandExecutorResult};
use crate::net::java::chunk_data::anti_xray::{AntiXray, AntiXraySettings};
use pumpkin_config::world::AntiXrayConfig;
use pumpkin_data::Block;
use pumpkin_util::PermissionLvl;
use pumpkin_util::permission::{Permission, PermissionDefault, PermissionRegistry};
use pumpkin_util::text::TextComponent;
use pumpkin_util::translation::{Locale, get_translation, get_translation_text};
use std::sync::Arc;

const DESCRIPTION: &str = "Manage Anti-Xray for the current dimension until restart.";
const PERMISSION: &str = "pumpkin:command.antixray";

#[derive(Clone, Copy)]
enum BlockList {
    Hidden,
    Replacement,
}

impl BlockList {
    fn display(self, config: &AntiXrayConfig, locale: Locale) -> String {
        let (key, blocks) = match self {
            Self::Hidden => (
                "pumpkin:commands.antixray.hidden_blocks",
                &config.hidden_blocks,
            ),
            Self::Replacement => (
                "pumpkin:commands.antixray.replacement_blocks",
                &config.replacement_blocks,
            ),
        };
        get_translation_text(key, locale, vec![TextComponent::text(blocks.join(", ")).0])
    }
}

#[derive(Clone, Copy)]
enum Action {
    Status,
    Reset,
    Enabled(Option<bool>),
    Mode,
    LavaObscures,
    UsePermission,
    MaxBlockHeight,
    UpdateRadius,
    List(BlockList),
    Edit(BlockList, bool),
}

impl Action {
    fn apply(
        self,
        context: &CommandContext,
        config: &mut AntiXrayConfig,
    ) -> Result<(), CommandSyntaxError> {
        match self {
            Self::Status | Self::List(_) => {}
            Self::Reset => {
                *config = context
                    .server()
                    .advanced_config
                    .world
                    .anti_xray
                    .for_dimension(context.world().dimension.minecraft_name);
            }
            Self::Enabled(value) => {
                config.enabled = match value {
                    Some(enabled) => enabled,
                    None => BoolArgumentType::get(context, "value")?,
                };
            }
            Self::Mode => config.engine_mode = IntegerArgumentType::get(context, "mode")? as u8,
            Self::LavaObscures => config.lava_obscures = BoolArgumentType::get(context, "value")?,
            Self::UsePermission => config.use_permission = BoolArgumentType::get(context, "value")?,
            Self::MaxBlockHeight => {
                config.max_block_height = IntegerArgumentType::get(context, "height")?;
            }
            Self::UpdateRadius => {
                config.update_radius = IntegerArgumentType::get(context, "radius")?;
            }
            Self::Edit(list, add) => {
                let block = BlockArgumentType::get(context, "block")?.block;
                let blocks = match list {
                    BlockList::Hidden => &mut config.hidden_blocks,
                    BlockList::Replacement => &mut config.replacement_blocks,
                };
                let matches = |name: &String| Block::from_name(name) == Some(block);
                if add {
                    if !blocks.iter().any(matches) {
                        blocks.push(block.name.to_owned());
                    }
                } else {
                    blocks.retain(|name| !matches(name));
                }
            }
        }
        Ok(())
    }

    fn run(
        self,
        context: &CommandContext,
    ) -> Result<(Arc<AntiXraySettings>, bool), CommandSyntaxError> {
        let world = context.world();
        let mut current = world.anti_xray.load_full();
        if matches!(self, Self::Status | Self::List(_)) {
            return Ok((current, false));
        }

        // Retry against the latest snapshot so simultaneous commands cannot lose each other's edits.
        loop {
            let mut config = current.config.clone();
            self.apply(context, &mut config)?;
            AntiXraySettings::normalize(&mut config);
            if config == current.config {
                return Ok((current, false));
            }
            let next = Arc::new(
                if matches!(self, Self::Edit(BlockList::Replacement, _))
                    && config.engine_mode == AntiXrayConfig::HIDE
                {
                    AntiXraySettings {
                        config,
                        rules: current.rules.clone(),
                    }
                } else {
                    AntiXraySettings::new(config, &world.dimension)
                },
            );
            let previous = world.anti_xray.compare_and_swap(&current, next.clone());
            if Arc::ptr_eq(&previous, &current) {
                return Ok((next, true));
            }
            current = arc_swap::Guard::into_inner(previous);
        }
    }
}

fn status(settings: &AntiXraySettings, dimension: &'static str, locale: Locale) -> String {
    let config = &settings.config;
    let flag = |enabled: bool| {
        let key = if enabled {
            "pumpkin:commands.antixray.on"
        } else {
            "pumpkin:commands.antixray.off"
        };
        TextComponent::text(get_translation(key, locale)).0
    };
    get_translation_text(
        "pumpkin:commands.antixray.status",
        locale,
        vec![
            TextComponent::text(dimension).0,
            flag(config.enabled),
            TextComponent::text(config.engine_mode.to_string()).0,
            TextComponent::text(config.max_block_height.to_string()).0,
            TextComponent::text(config.update_radius.to_string()).0,
            flag(config.lava_obscures),
            flag(config.use_permission),
        ],
    )
}

impl CommandExecutor for Action {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let (settings, changed) = self.run(context)?;
        let locale = context.source.output.get_locale();
        let mut message = match *self {
            Self::List(list) | Self::Edit(list, _) => list.display(&settings.config, locale),
            _ => status(&settings, context.world().dimension.minecraft_name, locale),
        };
        if settings.config.enabled && settings.rules.is_none() {
            message.push('\n');
            message.push_str(&get_translation(
                "pumpkin:commands.antixray.no_targets",
                locale,
            ));
        }
        if changed {
            message.push('\n');
            message.push_str(&get_translation(
                "pumpkin:commands.antixray.updated",
                locale,
            ));
        }
        context
            .source
            .send_feedback(TextComponent::text(message), changed);
        Ok(1)
    }
}

pub fn register(dispatcher: &mut CommandDispatcher, registry: &PermissionRegistry) {
    registry.register_permission_or_panic(Permission::new(
        PERMISSION,
        DESCRIPTION,
        PermissionDefault::Op(PermissionLvl::Four),
    ));
    let mut root = command("antixray", DESCRIPTION)
        .requires(PERMISSION)
        .requires(|source: &CommandSource| source.output.has_permission_lvl(PermissionLvl::Four))
        .executes(Action::Status)
        .then(literal("status").executes(Action::Status))
        .then(literal("reset").executes(Action::Reset))
        .then(literal("on").executes(Action::Enabled(Some(true))))
        .then(literal("off").executes(Action::Enabled(Some(false))))
        .then(
            literal("max_block_height").then(
                argument("height", IntegerArgumentType::any()).executes(Action::MaxBlockHeight),
            ),
        )
        .then(
            literal("update_radius").then(
                argument(
                    "radius",
                    IntegerArgumentType::new(0, AntiXray::MAX_UPDATE_RADIUS),
                )
                .executes(Action::UpdateRadius),
            ),
        );
    for name in ["mode", "engine_mode"] {
        let modes = IntegerArgumentType::new(
            i32::from(AntiXrayConfig::HIDE),
            i32::from(AntiXrayConfig::OBFUSCATE_LAYER),
        );
        root = root.then(literal(name).then(argument("mode", modes).executes(Action::Mode)));
    }
    for (name, action) in [
        ("enabled", Action::Enabled(None)),
        ("lava_obscures", Action::LavaObscures),
        ("use_permission", Action::UsePermission),
    ] {
        root = root.then(literal(name).then(argument("value", BoolArgumentType).executes(action)));
    }
    for (name, list) in [
        ("hidden_blocks", BlockList::Hidden),
        ("replacement_blocks", BlockList::Replacement),
    ] {
        let mut node = literal(name).executes(Action::List(list));
        for (operation, add) in [("add", true), ("remove", false)] {
            node = node.then(
                literal(operation)
                    .then(argument("block", BlockArgumentType).executes(Action::Edit(list, add))),
            );
        }
        root = root.then(node);
    }
    dispatcher.register(root);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::CommandSender;

    #[test]
    fn antixray_requires_level_four_even_with_the_permission_node() {
        let mut dispatcher = CommandDispatcher::new();
        register(&mut dispatcher, &PermissionRegistry::default());
        let mut source = CommandSource::dummy();
        assert!(source.has_permission(PERMISSION));
        let input = "antixray mode 3";
        let parsed = dispatcher.parse_input(input, &source);
        assert!(parsed.context.build(input).command.is_none());

        source.output = CommandSender::Console;
        for input in [
            "antixray mode 2",
            "antixray mode 3",
            "antixray engine_mode 3",
        ] {
            let parsed = dispatcher.parse_input(input, &source);
            assert_eq!(parsed.reader.remaining_length(), 0);
            assert!(parsed.context.build(input).command.is_some());
        }
        let input = "antixray mode 4";
        let parsed = dispatcher.parse_input(input, &source);
        assert!(parsed.context.build(input).command.is_none());
    }
}
