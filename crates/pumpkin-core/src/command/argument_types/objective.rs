use crate::command::{
    CommandSource,
    argument_types::argument_type::{ArgumentType, JavaClientArgumentType},
    context::command_context::CommandContext,
    errors::command_syntax_error::CommandSyntaxError,
    errors::error_types::CommandErrorType,
    string_reader::StringReader,
    suggestion::suggestions::{Suggestions, SuggestionsBuilder},
};
use crate::world::scoreboard::{Scoreboard, ScoreboardObjective, criteria::ObjectiveCriterion};
use pumpkin_data::statistic::StatisticCategory;
use pumpkin_data::translation;
use pumpkin_util::text::TextComponent;
use pumpkin_util::text::color::NamedColor;
use pumpkin_util::text::hover::HoverEvent;

pub(crate) const OBJECTIVE_NOT_FOUND_ERROR: CommandErrorType<1> = CommandErrorType::new(
    translation::java::ARGUMENTS_OBJECTIVE_NOTFOUND,
    translation::java::ARGUMENTS_OBJECTIVE_NOTFOUND,
);

pub(crate) const OBJECTIVE_READ_ONLY_ERROR: CommandErrorType<1> = CommandErrorType::new(
    translation::java::ARGUMENTS_OBJECTIVE_READONLY,
    translation::java::ARGUMENTS_OBJECTIVE_READONLY,
);

const READ_ONLY_SCORE: &str = "Cannot modify read-only score";

pub(crate) const READ_ONLY_SCORE_ERROR: CommandErrorType<0> = CommandErrorType::new(
    translation::java::COMMAND_FAILED,
    translation::java::COMMAND_FAILED,
);

/// The failure of a command that writes a read-only score past the argument check.
pub(crate) fn read_only_score_error() -> CommandSyntaxError {
    #[expect(
        deprecated,
        reason = "vanilla reports command.failed and puts this text on the hover"
    )]
    let message = TextComponent::translate(translation::java::COMMAND_FAILED, Vec::new())
        .hover_event(HoverEvent::show_text(TextComponent::text(READ_ONLY_SCORE)));
    CommandSyntaxError::create_without_context(&READ_ONLY_SCORE_ERROR, message)
}

const INVALID_CRITERION: CommandErrorType<1> = CommandErrorType::new(
    translation::java::ARGUMENT_CRITERIA_INVALID,
    translation::java::ARGUMENT_CRITERIA_INVALID,
);

pub(crate) struct ObjectiveCriterionArgument;

impl ArgumentType<CommandSource> for ObjectiveCriterionArgument {
    type Item = ObjectiveCriterion;

    fn parse(&self, reader: &mut StringReader) -> Result<Self::Item, CommandSyntaxError> {
        let start = reader.cursor();
        reader.read_until_space();
        let name = &reader.string()[start..reader.cursor()];
        let Some(criterion) = ObjectiveCriterion::parse(name) else {
            let name = name.to_string();
            reader.set_cursor(start);
            return Err(INVALID_CRITERION.create(reader, TextComponent::text(name)));
        };
        Ok(criterion)
    }

    fn client_side_parser(&self) -> JavaClientArgumentType {
        JavaClientArgumentType::ObjectiveCriteria
    }

    fn list_suggestions(&self, _: &CommandContext, mut builder: SuggestionsBuilder) -> Suggestions {
        for &(name, _) in ObjectiveCriterion::BUILTIN_NAMES {
            builder = builder.filter_and_suggest_one(name);
        }
        for color in NamedColor::ALL {
            builder = builder.filter_and_suggest_one(format!("teamkill.{color}"));
            builder = builder.filter_and_suggest_one(format!("killedByTeam.{color}"));
        }
        for &key in StatisticCategory::REGISTRY_KEYS {
            let prefix = format!("minecraft.{key}:minecraft.");
            let remaining = builder.remaining_lowercase();
            if (prefix.starts_with(remaining) || remaining.starts_with(&prefix))
                && let Some(category) = StatisticCategory::from_registry_key(key)
            {
                for path in ObjectiveCriterion::statistic_paths(category) {
                    builder = builder.filter_and_suggest_one(format!("{prefix}{path}"));
                }
            }
        }
        builder.build()
    }

    fn examples(&self) -> Vec<String> {
        vec![
            "dummy".into(),
            "teamkill.red".into(),
            "minecraft.mined:minecraft.dirt".into(),
        ]
    }
}

/// Represents an argument type parsing a scoreboard objective name.
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
pub struct ObjectiveArgumentType;

impl ArgumentType<CommandSource> for ObjectiveArgumentType {
    type Item = String;

    fn parse(&self, reader: &mut StringReader) -> Result<Self::Item, CommandSyntaxError> {
        let name = reader.read_unquoted_string();
        Ok(name)
    }

    fn client_side_parser(&'_ self) -> JavaClientArgumentType {
        JavaClientArgumentType::Objective
    }

    fn list_suggestions(
        &self,
        context: &CommandContext,
        mut builder: SuggestionsBuilder,
    ) -> Suggestions {
        let scoreboard = context
            .world()
            .scoreboard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for objective_name in scoreboard.get_objectives().keys() {
            builder = builder.filter_and_suggest_one(objective_name.as_str());
        }
        builder.build()
    }

    fn examples(&self) -> Vec<String> {
        vec!["objective".to_string(), "trigger_obj".to_string()]
    }
}

impl ObjectiveArgumentType {
    /// Returns a [`CommandContext`]'s parsed `String` argument as a string slice.
    pub fn get<'a>(context: &'a CommandContext, name: &str) -> Result<&'a str, CommandSyntaxError> {
        Ok(context.get_argument::<String>(name)?.as_str())
    }

    /// Resolves the parsed objective against the scoreboard, like vanilla's
    /// `ObjectiveArgument.getObjective`, and fails when it does not exist.
    pub fn objective_or_error<'a>(
        scoreboard: &'a Scoreboard,
        name: &str,
    ) -> Result<&'a ScoreboardObjective, CommandSyntaxError> {
        scoreboard.get_objective(name).ok_or_else(|| {
            OBJECTIVE_NOT_FOUND_ERROR.create_without_context(TextComponent::text(name.to_string()))
        })
    }

    /// Resolves the objective and rejects criteria that vanilla registers as
    /// read-only, like `ObjectiveArgument.getWritableObjective`.
    pub fn writable_objective_or_error<'a>(
        scoreboard: &'a Scoreboard,
        name: &str,
    ) -> Result<&'a ScoreboardObjective, CommandSyntaxError> {
        let objective = Self::objective_or_error(scoreboard, name)?;
        // These are the six criteria registered as read-only by vanilla ObjectiveCriteria.
        if objective.criterion.is_read_only() {
            return Err(OBJECTIVE_READ_ONLY_ERROR
                .create_without_context(TextComponent::text(name.to_string())));
        }
        Ok(objective)
    }
}
