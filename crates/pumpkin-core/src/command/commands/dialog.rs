use crate::command::argument_builder::{ArgumentBuilder, argument, command, literal};
use crate::command::argument_types::dialog::{DialogArg, DialogArgumentType};
use crate::command::argument_types::entity::EntityArgumentType;
use crate::command::context::command_context::CommandContext;
use crate::command::errors::error_types::LiteralCommandErrorType;
use crate::command::node::dispatcher::CommandDispatcher;
use crate::command::node::{CommandExecutor, CommandExecutorResult};
use pumpkin_protocol::IdOr;
use pumpkin_protocol::java::client::dialog::DialogNBT;
use pumpkin_protocol::java::client::play::{CPlayClearDialog, CPlayShowDialog};
use pumpkin_util::PermissionLvl;
use pumpkin_util::permission::{Permission, PermissionDefault, PermissionRegistry};
use pumpkin_util::text::TextComponent;

const DESCRIPTION: &str = "Manages player dialog screens.";
const PERMISSION: &str = "minecraft:command.dialog";

const ARG_TARGETS: &str = "targets";
const ARG_DIALOG: &str = "dialog";

struct DialogClearExecutor;

impl CommandExecutor for DialogClearExecutor {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let targets = EntityArgumentType::get_players(context, ARG_TARGETS)?;

        let count = targets.len();
        let packet = CPlayClearDialog::new();
        for player in &targets {
            player.try_send_client_packet(&packet);
        }

        let msg = if count == 1 {
            TextComponent::text(format!(
                "Cleared dialog for {}",
                targets[0].gameprofile.name
            ))
        } else {
            TextComponent::text(format!("Cleared dialogs for {count} players"))
        };
        context.source.send_feedback(msg, true);

        Ok(count as i32)
    }
}

static REGISTRY_ERROR: LiteralCommandErrorType = LiteralCommandErrorType::new(
    "Unknown dialog. Use an inline SNBT dialog or a registered dialog id.",
);

struct DialogShowExecutor;

impl CommandExecutor for DialogShowExecutor {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let targets = EntityArgumentType::get_players(context, ARG_TARGETS)?;
        let dialog_arg = DialogArgumentType::get(context, ARG_DIALOG)?;

        match dialog_arg {
            DialogArg::Nbt(compound) => {
                let count = targets.len();
                let dialog_nbt = DialogNBT::from_nbt(compound);
                let packet = CPlayShowDialog::new(IdOr::Value(dialog_nbt));

                for player in &targets {
                    player.try_send_client_packet(&packet);
                }

                let msg = if count == 1 {
                    TextComponent::text(format!("Showed dialog to {}", targets[0].gameprofile.name))
                } else {
                    TextComponent::text(format!("Showed dialog to {count} players"))
                };
                context.source.send_feedback(msg, true);

                Ok(count as i32)
            }
            DialogArg::Id(id) => {
                let Some(server) = context.source.server.as_ref() else {
                    return Err(REGISTRY_ERROR.create_without_context());
                };
                let entry_id = id.to_string();
                let root = if let Some(data) = server
                    .datapack_manager
                    .get_dynamic_registry_entry_data("minecraft:dialog", &entry_id)
                {
                    let mut cursor = std::io::Cursor::new(&data[..]);
                    let mut reader = pumpkin_nbt::deserializer::NbtReadHelperJava::new(
                        pumpkin_nbt::deserializer::NbtStreamReader(&mut cursor),
                    );
                    let Ok(nbt) = pumpkin_nbt::Nbt::read_unnamed(&mut reader) else {
                        return Err(REGISTRY_ERROR.create_without_context());
                    };
                    nbt.root_tag
                } else if entry_id == crate::quick_actions::DIALOG_ID {
                    // Built-in dialog is appended to the registry sent to clients,
                    // but it is not part of the datapack registry data.
                    crate::quick_actions::dialog().to_nbt(&pumpkin_data::packet::CURRENT_MC_VERSION)
                } else {
                    return Err(REGISTRY_ERROR.create_without_context());
                };
                let count = targets.len();
                let dialog_nbt = DialogNBT::from_nbt(&root);
                let packet = CPlayShowDialog::new(IdOr::Value(dialog_nbt));

                for player in &targets {
                    player.try_send_client_packet(&packet);
                }

                let msg = if count == 1 {
                    TextComponent::text(format!(
                        "Showed dialog {entry_id} to {}",
                        targets[0].gameprofile.name
                    ))
                } else {
                    TextComponent::text(format!("Showed dialog {entry_id} to {count} players"))
                };
                context.source.send_feedback(msg, true);

                Ok(count as i32)
            }
        }
    }
}

pub fn register(dispatcher: &mut CommandDispatcher, registry: &PermissionRegistry) {
    registry.register_permission_or_panic(Permission::new(
        PERMISSION,
        DESCRIPTION,
        PermissionDefault::Op(PermissionLvl::Two),
    ));

    dispatcher.register(
        command("dialog", DESCRIPTION)
            .requires(PERMISSION)
            .then(literal("clear").then(
                argument(ARG_TARGETS, EntityArgumentType::Players).executes(DialogClearExecutor),
            ))
            .then(
                literal("show").then(
                    argument(ARG_TARGETS, EntityArgumentType::Players).then(
                        argument(ARG_DIALOG, DialogArgumentType).executes(DialogShowExecutor),
                    ),
                ),
            ),
    );
}
