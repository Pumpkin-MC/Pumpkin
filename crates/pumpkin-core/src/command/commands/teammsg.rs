use crate::command::argument_builder::{ArgumentBuilder, argument, command};
use crate::command::argument_types::client_parsed::MessageArgumentType;
use crate::command::argument_types::core::string::StringArgumentType;
use crate::command::argument_types::entity_selector::resolve_message;
use crate::command::context::command_context::CommandContext;
use crate::command::errors::error_types::CommandErrorType;
use crate::command::node::Redirection;
use crate::command::node::dispatcher::CommandDispatcher;
use crate::command::node::{CommandExecutor, CommandExecutorResult};
use pumpkin_data::translation;
use pumpkin_data::world::{TEAM_MSG_COMMAND_INCOMING, TEAM_MSG_COMMAND_OUTGOING};
use pumpkin_util::permission::{Permission, PermissionDefault, PermissionRegistry};
use pumpkin_util::text::{TextComponent, click::ClickEvent, hover::HoverEvent};

const DESCRIPTION: &str = "Sends a message to your team.";
const PERMISSION: &str = "minecraft:command.teammsg";
const ARG_MESSAGE: &str = "message";

const NO_TEAM_ERROR: CommandErrorType<0> = CommandErrorType::new(
    translation::java::COMMANDS_TEAMMSG_FAILED_NOTEAM,
    translation::java::COMMANDS_TEAMMSG_FAILED_NOTEAM,
);

struct TeamMsgCommandExecutor;

impl CommandExecutor for TeamMsgCommandExecutor {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let entity = context.source.entity_or_err()?;
        let team = entity
            .get_shared_team()
            .ok_or_else(|| NO_TEAM_ERROR.create_without_context())?;
        let sender_display_name = &context.source.display_name;
        let team_display_name = team
            .formatted_display_name()
            .hover_event(HoverEvent::show_text(TextComponent::translate(
                translation::java::CHAT_TYPE_TEAM_HOVER,
                [],
            )))
            .click_event(ClickEvent::SuggestCommand {
                command: "/teammsg ".into(),
            });
        let message_component = resolve_message(
            StringArgumentType::get(context, ARG_MESSAGE)?,
            &context.source,
        )?;

        let mut recipients = 0;

        for player in context.server().get_all_players() {
            let is_sender = player.gameprofile.id == entity.get_entity().entity_uuid;
            if is_sender || team.players.contains(&player.gameprofile.name) {
                let (chat_type, key) = if is_sender {
                    (
                        TEAM_MSG_COMMAND_OUTGOING,
                        translation::java::CHAT_TYPE_TEAM_SENT,
                    )
                } else {
                    (
                        TEAM_MSG_COMMAND_INCOMING,
                        translation::java::CHAT_TYPE_TEAM_TEXT,
                    )
                };
                if player.client.java().is_some() {
                    player.send_message(
                        &message_component,
                        chat_type,
                        sender_display_name,
                        Some(&team_display_name),
                    );
                } else {
                    // Bedrock has no chat types, so it gets the decorated text.
                    player.send_system_message(&TextComponent::translate_cross(
                        key,
                        key,
                        [
                            team_display_name.clone(),
                            sender_display_name.clone(),
                            message_component.clone(),
                        ],
                    ));
                }
                recipients += 1;
            }
        }

        Ok(recipients)
    }
}

pub fn register(dispatcher: &mut CommandDispatcher, registry: &PermissionRegistry) {
    registry.register_permission_or_panic(Permission::new(
        PERMISSION,
        DESCRIPTION,
        PermissionDefault::Allow,
    ));

    let teammsg = dispatcher.register(
        command("teammsg", DESCRIPTION)
            .requires(PERMISSION)
            .then(argument(ARG_MESSAGE, MessageArgumentType).executes(TeamMsgCommandExecutor)),
    );

    // `tm` redirects to `teammsg`, as in vanilla's `TeamMsgCommand`.
    dispatcher.register(
        command("tm", DESCRIPTION)
            .requires(PERMISSION)
            .redirect(Redirection::Local(teammsg.into())),
    );
}
