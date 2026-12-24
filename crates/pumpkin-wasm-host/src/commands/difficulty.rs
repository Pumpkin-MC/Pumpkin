use pumpkin_core::command::{
    CommandContext, CommandSource,
    argument_types::argument_type::{ArgumentType, JavaClientArgumentType},
    errors::{command_syntax_error::CommandSyntaxError, error_types::CommandErrorType},
    string_reader::StringReader,
    suggestion::suggestions::{Suggestions, SuggestionsBuilder},
};
use pumpkin_data::translation::java::ARGUMENT_ENUM_INVALID;
use pumpkin_protocol::java::client::play::StringProtoArgBehavior;
use pumpkin_util::{Difficulty, text::TextComponent};

const INVALID: CommandErrorType<1> =
    CommandErrorType::new(ARGUMENT_ENUM_INVALID, ARGUMENT_ENUM_INVALID);

/// The client has no parser for difficulties.
pub struct DifficultyArgumentType;

impl ArgumentType<CommandSource> for DifficultyArgumentType {
    type Item = Difficulty;

    fn parse(&self, reader: &mut StringReader) -> Result<Difficulty, CommandSyntaxError> {
        let start = reader.cursor();
        let name = reader.read_unquoted_string();
        name.parse().map_err(|_| {
            reader.set_cursor(start);
            INVALID.create(reader, TextComponent::text(name))
        })
    }

    fn client_side_parser(&self) -> JavaClientArgumentType {
        JavaClientArgumentType::String(StringProtoArgBehavior::SingleWord)
    }

    fn list_suggestions(
        &self,
        _context: &CommandContext,
        mut builder: SuggestionsBuilder,
    ) -> Suggestions {
        for name in ["peaceful", "easy", "normal", "hard"] {
            builder = builder.filter_and_suggest_one(name);
        }
        builder.build()
    }
}
