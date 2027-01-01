use crate::command::argument_builder::{ArgumentBuilder, argument, command, literal};
use crate::command::argument_types::core::integer::IntegerArgumentType;
use crate::command::argument_types::objective::ObjectiveArgumentType;
use crate::command::context::command_context::CommandContext;
use crate::command::errors::error_types::CommandErrorType;
use crate::command::node::dispatcher::CommandDispatcher;
use crate::command::node::{CommandExecutor, CommandExecutorResult};
use crate::command::suggestion::provider::SuggestionProvider;
use crate::command::suggestion::suggestions::{Suggestions, SuggestionsBuilder};
use crate::entity::EntityBase;
use crate::world::scoreboard::{ObjectiveCriterion, ScoreboardScore};
use pumpkin_data::translation;
use pumpkin_protocol::codec::var_int::VarInt;
use pumpkin_util::permission::{Permission, PermissionDefault, PermissionRegistry};
use pumpkin_util::text::TextComponent;

const DESCRIPTION: &str = "Modifies a trigger scoreboard objective.";
const PERMISSION: &str = "minecraft:command.trigger";

const ARG_OBJECTIVE: &str = "objective";
const ARG_VALUE: &str = "value";

const INVALID_TRIGGER_ERROR: CommandErrorType<0> = CommandErrorType::new(
    translation::java::COMMANDS_TRIGGER_FAILED_INVALID,
    translation::java::COMMANDS_TRIGGER_FAILED_INVALID,
);

const UNPRIMED_TRIGGER_ERROR: CommandErrorType<0> = CommandErrorType::new(
    translation::java::COMMANDS_TRIGGER_FAILED_UNPRIMED,
    translation::java::COMMANDS_TRIGGER_FAILED_UNPRIMED,
);

enum TriggerExecutor {
    Simple,
    Add,
    Set,
}

impl CommandExecutor for TriggerExecutor {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let player = context.source.player_or_err()?;
        let player_name = player.gameprofile.name.clone();
        let objective_name = ObjectiveArgumentType::get(context, ARG_OBJECTIVE)?.to_string();
        let argument = match self {
            Self::Simple => None,
            Self::Add | Self::Set => Some(IntegerArgumentType::get(context, ARG_VALUE)?),
        };

        let display = player.get_display_name();
        let world = context.world().clone();

        let mut scoreboard = world
            .scoreboard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        let objective = ObjectiveArgumentType::objective_or_error(&scoreboard, &objective_name)?;
        if objective.criterion != ObjectiveCriterion::Trigger {
            return Err(INVALID_TRIGGER_ERROR.create_without_context());
        }
        let objective_display_name = objective.formatted_display_name();

        let score = scoreboard
            .get_score(&player_name, &objective_name)
            .filter(|score| !score.locked)
            .ok_or_else(|| UNPRIMED_TRIGGER_ERROR.create_without_context())?;

        let amount = argument.unwrap_or(1);
        let (new_value, success_key) = match self {
            Self::Simple => (
                score.value.0.wrapping_add(amount),
                translation::java::COMMANDS_TRIGGER_SIMPLE_SUCCESS,
            ),
            Self::Add => (
                score.value.0.wrapping_add(amount),
                translation::java::COMMANDS_TRIGGER_ADD_SUCCESS,
            ),
            Self::Set => (amount, translation::java::COMMANDS_TRIGGER_SET_SUCCESS),
        };

        let display_name =
            scoreboard.score_display_name(&player_name, &objective_name, Some(&display));
        let updated_score = ScoreboardScore {
            entity_name: player_name,
            objective_name,
            value: VarInt(new_value),
            display_name,
            number_format: score.number_format.clone(),
            locked: true,
        };
        scoreboard.update_score(&world, updated_score);
        drop(scoreboard);

        let mut arguments = vec![objective_display_name];
        arguments.extend(argument.map(|value| TextComponent::text(value.to_string())));
        context.source.send_feedback(
            TextComponent::translate_cross(success_key, success_key, arguments),
            true,
        );

        Ok(new_value)
    }
}

struct TriggerSuggestions;

impl SuggestionProvider for TriggerSuggestions {
    fn suggest(&self, context: &CommandContext, mut builder: SuggestionsBuilder) -> Suggestions {
        if let Some(entity) = context.source.entity.as_ref()
            && let Some(world) = context.source.world.as_ref()
        {
            let holder = entity.get_scoreboard_name();
            let board = world
                .scoreboard
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for (name, objective) in board.get_objectives() {
                if objective.criterion == ObjectiveCriterion::Trigger
                    && board
                        .get_score(&holder, name)
                        .is_some_and(|score| !score.locked)
                {
                    builder = builder.filter_and_suggest_one(name.as_str());
                }
            }
        }
        builder.build()
    }
}

pub fn register(dispatcher: &mut CommandDispatcher, registry: &PermissionRegistry) {
    registry.register_permission_or_panic(Permission::new(
        PERMISSION,
        DESCRIPTION,
        PermissionDefault::Allow,
    ));

    dispatcher.register(
        command("trigger", DESCRIPTION).requires(PERMISSION).then(
            argument(ARG_OBJECTIVE, ObjectiveArgumentType)
                .suggests(TriggerSuggestions)
                .executes(TriggerExecutor::Simple)
                .then(literal("add").then(
                    argument(ARG_VALUE, IntegerArgumentType::any()).executes(TriggerExecutor::Add),
                ))
                .then(literal("set").then(
                    argument(ARG_VALUE, IntegerArgumentType::any()).executes(TriggerExecutor::Set),
                )),
        ),
    );
}
