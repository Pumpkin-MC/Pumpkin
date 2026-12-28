use pumpkin_data::translation;
use pumpkin_util::PermissionLvl;
use pumpkin_util::permission::{Permission, PermissionDefault, PermissionRegistry};

use crate::command::argument_builder::{ArgumentBuilder, argument, command};
use crate::command::argument_types::game_profile::GameProfileArgumentType;
use crate::command::commands::op::change_operators;
use crate::command::context::command_context::CommandContext;
use crate::command::errors::error_types::CommandErrorType;
use crate::command::node::dispatcher::CommandDispatcher;
use crate::command::node::{CommandExecutor, CommandExecutorResult};
use crate::command::suggestion::provider::{SuggestionProvider, SuggestionProviderResult};
use crate::command::suggestion::suggestions::SuggestionsBuilder;
use crate::data::SaveJSONConfiguration;

const DESCRIPTION: &str = "Revokes operator status from a player.";
const PERMISSION: &str = "minecraft:command.deop";

const ERROR_DEOP_FAILED: CommandErrorType<0> = CommandErrorType::new(
    translation::java::COMMANDS_DEOP_FAILED,
    translation::bedrock::COMMANDS_DEOP_FAILED,
);

struct DeopExecutor;

impl CommandExecutor for DeopExecutor {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let targets = GameProfileArgumentType::get(context, "targets")?;
        let server = context.source.server();
        let changed = change_operators(&context.source, targets, None);
        if changed == 0 {
            return Err(ERROR_DEOP_FAILED.create_without_context());
        }
        server.data.operator_config.write().unwrap().save();
        super::whitelist::kick_non_whitelisted_players(server);
        Ok(changed)
    }
}

struct DeopSuggestionProvider;

impl SuggestionProvider for DeopSuggestionProvider {
    fn suggest(
        &self,
        context: &CommandContext,
        mut builder: SuggestionsBuilder,
    ) -> SuggestionProviderResult {
        let ops = context.server().data.operator_config.read().unwrap();
        for op in &ops.ops {
            builder = builder.suggest(op.name.clone());
        }
        builder.build()
    }
}

pub fn register(dispatcher: &mut CommandDispatcher, registry: &PermissionRegistry) {
    registry.register_permission_or_panic(Permission::new(
        PERMISSION,
        DESCRIPTION,
        PermissionDefault::Op(PermissionLvl::Three),
    ));

    dispatcher.register(
        command("deop", DESCRIPTION).requires(PERMISSION).then(
            argument("targets", GameProfileArgumentType)
                .suggests(DeopSuggestionProvider)
                .executes(DeopExecutor),
        ),
    );
}
