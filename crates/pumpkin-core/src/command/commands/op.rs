use crate::command::argument_builder::{ArgumentBuilder, argument, command};
use crate::command::argument_types::game_profile::GameProfileArgumentType;
use crate::command::context::command_context::CommandContext;
use crate::command::context::command_source::CommandSource;
use crate::command::errors::error_types::CommandErrorType;
use crate::command::node::dispatcher::CommandDispatcher;
use crate::command::node::{CommandExecutor, CommandExecutorResult};
use crate::command::suggestion::provider::{SuggestionProvider, SuggestionProviderResult};
use crate::command::suggestion::suggestions::SuggestionsBuilder;
use crate::data::SaveJSONConfiguration;
use crate::net::GameProfile;
use pumpkin_config::op::Op;
use pumpkin_data::translation;
use pumpkin_util::PermissionLvl;
use pumpkin_util::permission::{Permission, PermissionDefault, PermissionRegistry};
use pumpkin_util::text::TextComponent;

pub const ALREADY_OP_ERROR_TYPE: CommandErrorType<0> = CommandErrorType::new(
    translation::java::COMMANDS_OP_FAILED,
    translation::bedrock::COMMANDS_OP_FAILED,
);

const DESCRIPTION: &str = "Grants operator status to a player.";
const PERMISSION: &str = "minecraft:command.op";
const ARG_TARGETS: &str = "targets";

struct OpCommandExecutor;

pub(super) fn change_operators(
    source: &CommandSource,
    profiles: Vec<GameProfile>,
    level: Option<PermissionLvl>,
) -> i32 {
    let (java, bedrock) = if level.is_some() {
        (
            translation::java::COMMANDS_OP_SUCCESS,
            translation::bedrock::COMMANDS_OP_SUCCESS,
        )
    } else {
        (
            translation::java::COMMANDS_DEOP_SUCCESS,
            translation::bedrock::COMMANDS_DEOP_SUCCESS,
        )
    };
    let mut changed = 0;
    for profile in profiles {
        let updated = source.server().edit_operators(|config| {
            // A level of zero is still an operator entry. Only deop removes it.
            let Some(level) = level else {
                let removed = config.remove_entry(profile.id);
                return (removed, removed.then_some(profile.id));
            };
            let previous = config.get_entry(&profile.id);
            if previous.is_some_and(|op| op.level == level) {
                return (false, None);
            }
            let bypass = previous.is_some_and(|op| op.bypasses_player_limit);
            config.set_entry(Op::new(profile.id, profile.name.clone(), level, bypass));
            (true, Some(profile.id))
        });
        if !updated {
            continue;
        }
        // Feedback recipients depend on who is already an operator.
        source.send_feedback(
            TextComponent::translate_cross(java, bedrock, [TextComponent::text(profile.name)]),
            true,
        );
        changed += 1;
    }
    changed
}

impl CommandExecutor for OpCommandExecutor {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let server = context.server();
        let profiles = GameProfileArgumentType::get(context, ARG_TARGETS)?;

        let changed = change_operators(
            &context.source,
            profiles,
            Some(server.basic_config.op_permission_level),
        );
        if changed == 0 {
            return Err(ALREADY_OP_ERROR_TYPE.create_without_context());
        }
        server.data.operator_config.write().unwrap().save();
        Ok(changed)
    }
}

struct OpSuggestionProvider;

impl SuggestionProvider for OpSuggestionProvider {
    fn suggest(
        &self,
        context: &CommandContext,
        mut builder: SuggestionsBuilder,
    ) -> SuggestionProviderResult {
        // Suggest every non-opped player.
        let ops = context.server().data.operator_config.read().unwrap();
        for player in context.source.server().get_all_players() {
            if ops.ops.iter().all(|op| op.uuid != player.gameprofile.id) {
                builder = builder.suggest(player.gameprofile.name.clone());
            }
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
        command("op", DESCRIPTION).requires(PERMISSION).then(
            argument(ARG_TARGETS, GameProfileArgumentType)
                .suggests(OpSuggestionProvider)
                .executes(OpCommandExecutor),
        ),
    );
}

#[cfg(test)]
mod tests {
    use pumpkin_data::{dimension::Dimension, packet::CURRENT_MC_VERSION};
    use pumpkin_protocol::{
        java::{
            client::play::{CCommands, CEntityStatus, CKeepAlive, CSystemChatMessage},
            packet_decoder::TCPNetworkDecoder,
        },
        packet::MultiVersionJavaPacket,
    };

    use super::change_operators;
    use crate::{command::CommandSender, entity::ai::test_support, test_support::TestServer};

    #[tokio::test]
    async fn feedback_reaches_only_operators_at_each_target()
    -> Result<(), Box<dyn std::error::Error>> {
        let server = TestServer::new();
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (first, _peer) = test_support::java_sound_recipient(&server, &world, "Alex")?;
        let (second, peer) = test_support::java_sound_recipient(&server, &world, "Steve")?;
        let source = CommandSender::Console.into_source(&server);
        let client = second.client.java().unwrap();
        let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
        let status = CEntityStatus::to_id(CURRENT_MC_VERSION);
        let commands = CCommands::to_id(CURRENT_MC_VERSION);
        let feedback = CSystemChatMessage::to_id(CURRENT_MC_VERSION);

        // Steve hears only his own promotion, then only Alex's demotion.
        for (marker, level, expected) in [
            (
                1,
                Some(server.basic_config.op_permission_level),
                [status, commands, feedback],
            ),
            (2, None, [feedback, status, commands]),
        ] {
            let targets = vec![first.gameprofile.clone(), second.gameprofile.clone()];
            assert_eq!(change_operators(&source, targets, level), 2);
            assert!(client.try_send_packet(&CKeepAlive::new(marker)));
            let packets = test_support::read_java_packets_through_marker(
                &mut decoder,
                CURRENT_MC_VERSION,
                marker,
            )
            .await?;
            let order: Vec<_> = packets
                .iter()
                .map(|packet| packet.id)
                .filter(|id| expected.contains(id))
                .collect();
            assert_eq!(order, expected);
        }
        for player in [&first, &second] {
            let client = player.client.java().unwrap();
            client.close();
            client.await_tasks().await;
            server.remove_player(player);
        }
        Ok(())
    }
}
