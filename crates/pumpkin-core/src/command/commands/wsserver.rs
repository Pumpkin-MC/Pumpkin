use pumpkin_data::translation::bedrock::{
    COMMANDS_WSSERVER_INVALID_URL, COMMANDS_WSSERVER_REQUEST_FAILED,
};
use pumpkin_protocol::bedrock::client::automation_client_connect::CAutomationClientConnect;
use pumpkin_util::PermissionLvl;
use pumpkin_util::permission::{Permission, PermissionDefault, PermissionRegistry};

use crate::command::CommandSender;
use crate::command::argument_builder::{ArgumentBuilder, argument, command};
use crate::command::argument_types::core::string::StringArgumentType;
use crate::command::context::command_context::CommandContext;
use crate::command::context::command_source::{CommandSource, REQUIRES_PLAYER};
use crate::command::errors::error_types::CommandErrorType;
use crate::command::node::dispatcher::CommandDispatcher;
use crate::command::node::{CommandExecutor, CommandExecutorResult};
use crate::net::bedrock::BedrockClient;

const DESCRIPTION: &str = "Connects the Bedrock client to a WebSocket server.";
const PERMISSION: &str = "minecraft:command.wsserver";
const INVALID_URI: CommandErrorType<0> =
    CommandErrorType::new(COMMANDS_WSSERVER_INVALID_URL, COMMANDS_WSSERVER_INVALID_URL);
pub(in crate::command) const REQUEST_FAILED: CommandErrorType<0> = CommandErrorType::new(
    COMMANDS_WSSERVER_REQUEST_FAILED,
    COMMANDS_WSSERVER_REQUEST_FAILED,
);

fn client(source: &CommandSource) -> Option<&BedrockClient> {
    match &source.output {
        CommandSender::Player(player) => player.client.bedrock().map(AsRef::as_ref),
        _ => None,
    }
}

struct Connect;

impl CommandExecutor for Connect {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let client =
            client(&context.source).ok_or_else(|| REQUIRES_PLAYER.create_without_context())?;
        let uri = StringArgumentType::get(context, "serverUri")?;
        // The dedicated Bedrock server rejects an empty decoded URI.
        if uri.is_empty() {
            return Err(INVALID_URI.create_without_context());
        }
        let bytes = client
            .serialize_packet(&CAutomationClientConnect { uri })
            .map_err(|_| REQUEST_FAILED.create_without_context())?;
        if !client.try_queue_packet_data(bytes) {
            return Err(REQUEST_FAILED.create_without_context());
        }
        Ok(1)
    }
}

pub fn register(dispatcher: &mut CommandDispatcher, registry: &PermissionRegistry) {
    registry.register_permission_or_panic(Permission::new(
        PERMISSION,
        DESCRIPTION,
        PermissionDefault::Op(PermissionLvl::Two),
    ));
    dispatcher.register_with_aliases(
        command("wsserver", DESCRIPTION)
            .requires(PERMISSION)
            .requires(|source: &CommandSource| {
                client(source).is_some()
                    && source
                        .server
                        .as_ref()
                        .is_some_and(|server| server.level_info.load().allow_commands)
            })
            .then(argument("serverUri", StringArgumentType::GreedyPhrase).executes(Connect)),
        &["connect"],
    );
}
