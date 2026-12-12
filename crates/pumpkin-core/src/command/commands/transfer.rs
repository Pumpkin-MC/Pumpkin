use std::sync::Arc;

use indexmap::IndexMap;
use pumpkin_util::PermissionLvl;
use pumpkin_util::permission::{Permission, PermissionDefault, PermissionRegistry};
use pumpkin_util::text::TextComponent;
use tracing::info;

use crate::command::argument_builder::{ArgumentBuilder, argument, command};
use crate::command::argument_types::core::integer::IntegerArgumentType;
use crate::command::argument_types::core::string::StringArgumentType;
use crate::command::argument_types::entity::EntityArgumentType;
use crate::command::context::command_context::CommandContext;
use crate::command::context::command_source::CommandSource;
use crate::command::errors::command_syntax_error::CommandSyntaxError;
use crate::command::errors::error_types::CommandErrorType;
use crate::command::node::dispatcher::CommandDispatcher;
use crate::command::node::{CommandExecutor, CommandExecutorResult};
use crate::entity::EntityBase;
use crate::entity::player::{PendingTransfer, Player};

const DESCRIPTION: &str = "Triggers a transfer of a player to another server.";
const PERMISSION: &str = "minecraft:command.transfer";

const ERROR_NOT_PLAYER: CommandErrorType<0> = CommandErrorType::new(
    pumpkin_data::translation::java::PERMISSIONS_REQUIRES_PLAYER,
    pumpkin_data::translation::java::PERMISSIONS_REQUIRES_PLAYER,
);

fn transfer_players(
    source: &CommandSource,
    hostname: &str,
    port: i32,
    players: &[Arc<Player>],
) -> Result<i32, CommandSyntaxError> {
    if players.is_empty() {
        return Err(ERROR_NOT_PLAYER.create_without_context());
    }

    let pending: Vec<_> = players
        .iter()
        .filter_map(|player| {
            player
                .transfer(hostname, port as u16)
                .map(|transfer| (player.clone(), transfer))
        })
        .collect();
    // The synchronous command result counts admissions; feedback uses the writer's result.
    let queued = i32::try_from(pending.len()).unwrap_or(i32::MAX);
    if pending.iter().any(|(_, transfer)| transfer.is_tracked()) {
        source
            .server()
            .runtime
            .spawn(report_transfers(source.clone(), pending));
    } else if !pending.is_empty() {
        let mut destinations = IndexMap::new();
        for (player, transfer) in pending {
            if let Ok(Some((hostname, port))) = transfer.finish_if_ready() {
                record_transfer(source, &mut destinations, player, hostname, port);
            }
        }
        send_transfer_feedback(source, destinations);
    }
    Ok(queued)
}

async fn report_transfers(source: CommandSource, pending: Vec<(Arc<Player>, PendingTransfer)>) {
    let mut destinations = IndexMap::new();
    for (player, transfer) in pending {
        if let Some((hostname, port)) = transfer.finish().await {
            record_transfer(&source, &mut destinations, player, hostname, port);
        }
    }
    send_transfer_feedback(&source, destinations);
}

fn record_transfer(
    source: &CommandSource,
    destinations: &mut IndexMap<(String, u16), Vec<Arc<Player>>>,
    player: Arc<Player>,
    hostname: String,
    port: u16,
) {
    info!(
        "[{}: Transferring {} to {hostname}:{port}]",
        source.name, player.gameprofile.name
    );
    destinations
        .entry((hostname, port))
        .or_default()
        .push(player);
}

fn send_transfer_feedback(
    source: &CommandSource,
    destinations: IndexMap<(String, u16), Vec<Arc<Player>>>,
) {
    for ((hostname, port), players) in destinations {
        let (key, target) = if let [player] = players.as_slice() {
            (
                "commands.transfer.success.single",
                player.get_display_name(),
            )
        } else {
            (
                "commands.transfer.success.multiple",
                TextComponent::text(players.len().to_string()),
            )
        };
        source.send_feedback(
            TextComponent::translate_cross(
                key,
                key,
                [
                    target,
                    TextComponent::text(hostname),
                    TextComponent::text(port.to_string()),
                ],
            ),
            true,
        );
    }
}

#[derive(Clone, Copy)]
enum TransferStep {
    HostOnly,
    HostAndPort,
    Full,
}

struct TransferExecutor {
    step: TransferStep,
}

impl CommandExecutor for TransferExecutor {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let hostname = StringArgumentType::get(context, "hostname")?;

        let port = match self.step {
            TransferStep::HostOnly => 25565,
            TransferStep::HostAndPort | TransferStep::Full => {
                IntegerArgumentType::get(context, "port")?
            }
        };

        let players = match self.step {
            TransferStep::HostOnly | TransferStep::HostAndPort => {
                let player = context
                    .source
                    .output
                    .as_player()
                    .ok_or_else(|| ERROR_NOT_PLAYER.create_without_context())?;
                vec![player]
            }
            TransferStep::Full => EntityArgumentType::get_players(context, "players")?,
        };

        transfer_players(&context.source, hostname, port, &players)
    }
}

pub fn register(dispatcher: &mut CommandDispatcher, registry: &PermissionRegistry) {
    registry.register_permission_or_panic(Permission::new(
        PERMISSION,
        DESCRIPTION,
        PermissionDefault::Op(PermissionLvl::Three),
    ));

    dispatcher.register(
        command("transfer", DESCRIPTION).requires(PERMISSION).then(
            argument("hostname", StringArgumentType::SingleWord)
                .executes(TransferExecutor {
                    step: TransferStep::HostOnly,
                })
                .then(
                    argument("port", IntegerArgumentType::new(1, 65535))
                        .executes(TransferExecutor {
                            step: TransferStep::HostAndPort,
                        })
                        .then(argument("players", EntityArgumentType::Players).executes(
                            TransferExecutor {
                                step: TransferStep::Full,
                            },
                        )),
                ),
        ),
    );
}
