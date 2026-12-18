use pumpkin_data::world::{MSG_COMMAND_INCOMING, MSG_COMMAND_OUTGOING};
use pumpkin_util::PermissionLvl;
use pumpkin_util::permission::{Permission, PermissionDefault, PermissionRegistry};
use pumpkin_util::text::TextComponent;

use crate::command::argument_builder::{ArgumentBuilder, argument, command};
use crate::command::argument_types::client_parsed::MessageArgumentType;
use crate::command::argument_types::core::string::StringArgumentType;
use crate::command::argument_types::entity::EntityArgumentType;
use crate::command::context::command_context::CommandContext;
use crate::command::node::Redirection;
use crate::command::node::dispatcher::CommandDispatcher;
use crate::command::node::{CommandExecutor, CommandExecutorResult};
use crate::entity::EntityBase;
use tracing::info;

const NAMES: [&str; 3] = ["msg", "tell", "w"];
const DESCRIPTION: &str = "Sends a private message to one or more players.";
const PERMISSION: &str = "minecraft:command.msg";

struct MsgExecutor;

impl CommandExecutor for MsgExecutor {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let targets = EntityArgumentType::get_players(context, "targets")?;
        let msg = StringArgumentType::get(context, "message")?;

        let sender_name = &context.source.display_name;
        let msg_text = TextComponent::text(msg.to_string());

        if let Some(player) = context.source.player_or_none() {
            for target in &targets {
                player.send_message(
                    &msg_text,
                    MSG_COMMAND_OUTGOING,
                    &player.get_display_name(),
                    Some(&target.get_display_name()),
                );
                target.send_message(
                    &msg_text,
                    MSG_COMMAND_INCOMING,
                    &player.get_display_name(),
                    Some(&target.get_display_name()),
                );
            }
        } else {
            for target in &targets {
                let target_name = target.get_display_name();
                target.send_message(
                    &msg_text,
                    MSG_COMMAND_INCOMING,
                    sender_name,
                    Some(&target_name),
                );
                let outgoing = TextComponent::translate_cross(
                    "commands.message.display.outgoing",
                    "commands.message.display.outgoing",
                    [target_name, msg_text.clone()],
                );
                // Vanilla sends the outgoing line to the command source. The console keeps its
                // feedback in the server log, so it goes through the logger like `/say` does.
                if context.source.output.is_console() && !context.source.silent {
                    info!("{}", outgoing.to_pretty_console());
                } else {
                    context.source.send_feedback(outgoing, false);
                }
            }
        }

        Ok(targets.len() as i32)
    }
}

pub fn register(dispatcher: &mut CommandDispatcher, registry: &PermissionRegistry) {
    registry.register_permission_or_panic(Permission::new(
        PERMISSION,
        DESCRIPTION,
        PermissionDefault::Op(PermissionLvl::Zero),
    ));

    let [main, aliases @ ..] = NAMES;
    let msg = dispatcher.register(
        command(main, DESCRIPTION).requires(PERMISSION).then(
            argument("targets", EntityArgumentType::Players)
                .then(argument("message", MessageArgumentType).executes(MsgExecutor)),
        ),
    );
    // `tell` and `w` redirect to `msg`, as in vanilla's `MsgCommand`.
    for alias in aliases {
        dispatcher.register(
            command(alias, DESCRIPTION)
                .requires(PERMISSION)
                .redirect(Redirection::Local(msg.into())),
        );
    }
}
