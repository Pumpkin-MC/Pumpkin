use std::io;

use crate::command::{
    CommandSource,
    argument_types::argument_type::{ArgumentType, JavaClientArgumentType},
    errors::{command_syntax_error::CommandSyntaxError, error_types::CommandErrorType},
    string_reader::StringReader,
};
use pumpkin_command::snbt::SnbtParser;
use pumpkin_data::translation;
use pumpkin_nbt::Nbt;
use pumpkin_util::text::{TextComponent, style::Style};

const INVALID_STYLE: CommandErrorType<1> = CommandErrorType::new(
    translation::java::ARGUMENT_STYLE_INVALID,
    translation::java::ARGUMENT_STYLE_INVALID,
);

pub struct StyleArgumentType;

impl ArgumentType<CommandSource> for StyleArgumentType {
    type Item = Style;

    fn parse(&self, reader: &mut StringReader) -> Result<Self::Item, CommandSyntaxError> {
        let tag = SnbtParser::parse_for_commands(reader)?;
        let invalid = |error: String| INVALID_STYLE.create(reader, TextComponent::text(error));
        let style = Style::from_nbt(&tag).map_err(|error| invalid(error.to_string()))?;
        // NBT strings have a length limit, and clients get the style as NBT.
        Nbt::from(style.to_nbt_compound())
            .write_unnamed_to_writer(io::sink())
            .map_err(|error| invalid(error.to_string()))?;
        Ok(style)
    }

    fn client_side_parser(&self) -> JavaClientArgumentType {
        JavaClientArgumentType::Style
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn style_reads_snbt_and_leaves_following_input() {
        let mut reader = StringReader::new("{color:'red',bold:true} next");
        let style = StyleArgumentType.parse(&mut reader).unwrap();
        assert_eq!(style.bold, Some(true));
        assert_eq!(serde_json::to_value(style).unwrap()["color"], "red");
        assert_eq!(reader.remaining_part(), " next");
    }

    #[test]
    fn invalid_style_is_rejected() {
        for input in ["1", "[]", "'red'", "{color:'not_a_color'}", "{bold:[]}"] {
            let error = StyleArgumentType
                .parse(&mut StringReader::new(input))
                .unwrap_err();
            assert!(error.is(&INVALID_STYLE), "{input}: {error:?}");
        }
    }

    #[test]
    fn style_must_fit_in_nbt() {
        let parse = |length: usize| {
            let input = format!("{{insertion:'{}'}}", "a".repeat(length));
            StyleArgumentType.parse(&mut StringReader::new(&input))
        };
        assert!(parse(65535).is_ok());
        assert!(parse(65536).unwrap_err().is(&INVALID_STYLE));
    }
}
