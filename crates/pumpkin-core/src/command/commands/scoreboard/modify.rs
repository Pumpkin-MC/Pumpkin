use super::{
    ARG_DISPLAY_NAME, ARG_OBJECTIVE, ArgumentBuilder, CommandContext, CommandExecutor,
    CommandExecutorResult, CommandSyntaxError, ComponentArgumentType, ObjectiveArgumentType,
    RenderType, Scoreboard, ScoreboardTarget, TextComponent, argument, literal, translation,
};
use crate::command::argument_types::core::bool::BoolArgumentType;
use crate::command::argument_types::style::StyleArgumentType;
use pumpkin_protocol::NumberFormat;
use pumpkin_util::text::style::Style;

const ARG_VALUE: &str = "value";
const ARG_CONTENTS: &str = "contents";
const ARG_STYLE: &str = "style";

enum ModifyExecutor {
    DisplayName,
    RenderType(RenderType),
    DisplayAutoUpdate,
    ClearFormat,
    BlankFormat,
    FixedFormat,
    StyledFormat,
}

impl CommandExecutor for ModifyExecutor {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let name = ObjectiveArgumentType::get(context, ARG_OBJECTIVE)?;
        let modification = match self {
            Self::DisplayName => {
                Modification::DisplayName(ComponentArgumentType::get(context, ARG_DISPLAY_NAME)?)
            }
            Self::RenderType(render_type) => Modification::RenderType(*render_type),
            Self::DisplayAutoUpdate => {
                Modification::DisplayAutoUpdate(BoolArgumentType::get(context, ARG_VALUE)?)
            }
            Self::ClearFormat => Modification::NumberFormat(None),
            Self::BlankFormat => Modification::NumberFormat(Some(NumberFormat::Blank)),
            Self::FixedFormat => Modification::NumberFormat(Some(NumberFormat::Fixed(
                ComponentArgumentType::get(context, ARG_CONTENTS)?,
            ))),
            Self::StyledFormat => Modification::NumberFormat(Some(NumberFormat::Styled(
                context.get_argument::<Style>(ARG_STYLE)?.clone(),
            ))),
        };
        let world = context.world();
        let feedback = {
            let mut scoreboard = world
                .scoreboard
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            modification.apply(&mut scoreboard, world, name)?
        };
        if let Some(feedback) = feedback {
            context.source.send_feedback(feedback, true);
        }
        Ok(0)
    }
}

enum Modification {
    DisplayName(TextComponent),
    RenderType(RenderType),
    DisplayAutoUpdate(bool),
    NumberFormat(Option<NumberFormat>),
}

impl Modification {
    fn apply(
        self,
        scoreboard: &mut Scoreboard,
        target: &impl ScoreboardTarget,
        name: &str,
    ) -> Result<Option<TextComponent>, CommandSyntaxError> {
        let mut objective = ObjectiveArgumentType::objective_or_error(scoreboard, name)?.clone();
        let (key, arguments) = match self {
            Self::DisplayName(display_name) => {
                if objective.display_name == display_name {
                    return Ok(None);
                }
                objective.display_name = display_name;
                (
                    translation::java::COMMANDS_SCOREBOARD_OBJECTIVES_MODIFY_DISPLAYNAME,
                    vec![
                        TextComponent::text(name.to_string()),
                        objective.formatted_display_name(),
                    ],
                )
            }
            Self::RenderType(render_type) => {
                if objective.render_type == render_type {
                    return Ok(None);
                }
                objective.render_type = render_type;
                (
                    translation::java::COMMANDS_SCOREBOARD_OBJECTIVES_MODIFY_RENDERTYPE,
                    vec![objective.formatted_display_name()],
                )
            }
            Self::DisplayAutoUpdate(value) => {
                if objective.display_auto_update == value {
                    return Ok(None);
                }
                objective.display_auto_update = value;
                let key = if value {
                    translation::java::COMMANDS_SCOREBOARD_OBJECTIVES_MODIFY_DISPLAYAUTOUPDATE_ENABLE
                } else {
                    translation::java::COMMANDS_SCOREBOARD_OBJECTIVES_MODIFY_DISPLAYAUTOUPDATE_DISABLE
                };
                (
                    key,
                    vec![
                        TextComponent::text(name.to_string()),
                        objective.formatted_display_name(),
                    ],
                )
            }
            Self::NumberFormat(format) => {
                let key = if format.is_some() {
                    translation::java::COMMANDS_SCOREBOARD_OBJECTIVES_MODIFY_OBJECTIVEFORMAT_SET
                } else {
                    translation::java::COMMANDS_SCOREBOARD_OBJECTIVES_MODIFY_OBJECTIVEFORMAT_CLEAR
                };
                objective.number_format = format;
                (key, vec![TextComponent::text(name.to_string())])
            }
        };
        scoreboard.update_objective(target, objective);
        Ok(Some(TextComponent::translate_cross(key, key, arguments)))
    }
}

pub(super) fn command() -> crate::command::argument_builder::LiteralArgumentBuilder {
    literal("modify").then(
        argument(ARG_OBJECTIVE, ObjectiveArgumentType)
            .then(
                literal("displayname").then(
                    argument(ARG_DISPLAY_NAME, ComponentArgumentType)
                        .executes(ModifyExecutor::DisplayName),
                ),
            )
            .then(
                literal("rendertype")
                    .then(
                        literal("integer")
                            .executes(ModifyExecutor::RenderType(RenderType::Integer)),
                    )
                    .then(
                        literal("hearts").executes(ModifyExecutor::RenderType(RenderType::Hearts)),
                    ),
            )
            .then(literal("displayautoupdate").then(
                argument(ARG_VALUE, BoolArgumentType).executes(ModifyExecutor::DisplayAutoUpdate),
            ))
            .then(
                literal("numberformat")
                    .executes(ModifyExecutor::ClearFormat)
                    .then(literal("blank").executes(ModifyExecutor::BlankFormat))
                    .then(
                        literal("fixed").then(
                            argument(ARG_CONTENTS, ComponentArgumentType)
                                .executes(ModifyExecutor::FixedFormat),
                        ),
                    )
                    .then(
                        literal("styled").then(
                            argument(ARG_STYLE, StyleArgumentType)
                                .executes(ModifyExecutor::StyledFormat),
                        ),
                    ),
            ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::argument_types::objective::OBJECTIVE_NOT_FOUND_ERROR;
    use crate::world::scoreboard::{NoTarget, ScoreboardObjective};

    #[derive(Default)]
    struct Packets(std::sync::Mutex<Vec<Vec<u8>>>);

    impl ScoreboardTarget for Packets {
        fn send_editioned<
            J: pumpkin_protocol::ClientPacket + Sync,
            B: pumpkin_protocol::BClientPacket + Sync,
        >(
            &self,
            java: &J,
            _: &B,
        ) {
            self.send_je(java);
        }

        fn send_je<J: pumpkin_protocol::ClientPacket + Sync>(&self, packet: &J) {
            let mut bytes = Vec::new();
            packet
                .write_packet_data(
                    &mut bytes,
                    &pumpkin_util::version::JavaMinecraftVersion::V_26_3,
                )
                .unwrap();
            self.0.lock().unwrap().push(bytes);
        }
    }

    fn scoreboard() -> Scoreboard {
        let mut scoreboard = Scoreboard::new();
        scoreboard.add_objective(
            &NoTarget,
            ScoreboardObjective::new(
                "test",
                TextComponent::text("Test"),
                RenderType::Integer,
                None,
                "dummy",
            ),
        );
        scoreboard
    }

    #[test]
    fn unchanged_name_render_type_and_auto_update_are_silent() {
        let mut scoreboard = scoreboard();
        let packets = Packets::default();
        for modification in [
            Modification::DisplayName(TextComponent::text("Test")),
            Modification::RenderType(RenderType::Integer),
            Modification::DisplayAutoUpdate(false),
        ] {
            assert!(
                modification
                    .apply(&mut scoreboard, &packets, "test")
                    .unwrap()
                    .is_none()
            );
        }
        assert!(packets.0.lock().unwrap().is_empty());
    }

    #[test]
    fn a_changed_objective_sends_an_update_with_its_number_format() {
        let mut scoreboard = scoreboard();
        let packets = Packets::default();
        Modification::NumberFormat(Some(NumberFormat::Styled(Style::default().bold())))
            .apply(&mut scoreboard, &packets, "test")
            .unwrap();
        let packets = packets.0.lock().unwrap();
        assert_eq!(packets.len(), 1);
        assert_eq!(&packets[0][..6], &[4, b't', b'e', b's', b't', 2]);
        assert!(packets[0].ends_with(&[1, 1, 10, 1, 0, 4, b'b', b'o', b'l', b'd', 1, 0]));
    }

    #[test]
    fn modifications_preserve_the_other_objective_properties() {
        let mut scoreboard = scoreboard();
        let feedback = Modification::DisplayName(TextComponent::text("New title"))
            .apply(&mut scoreboard, &NoTarget, "test")
            .unwrap()
            .unwrap();
        let feedback = serde_json::to_value(feedback).unwrap();
        assert_eq!(
            feedback["translate"],
            "commands.scoreboard.objectives.modify.displayname"
        );
        assert_eq!(feedback["with"][0]["text"], "test");
        assert_eq!(feedback["with"][1]["translate"], "chat.square_brackets");
        assert_eq!(feedback["with"][1]["with"][0]["text"], "New title");
        Modification::RenderType(RenderType::Hearts)
            .apply(&mut scoreboard, &NoTarget, "test")
            .unwrap();
        Modification::DisplayAutoUpdate(true)
            .apply(&mut scoreboard, &NoTarget, "test")
            .unwrap();
        Modification::NumberFormat(Some(NumberFormat::Blank))
            .apply(&mut scoreboard, &NoTarget, "test")
            .unwrap();
        let objective = scoreboard.get_objective("test").unwrap();
        assert_eq!(objective.display_name, TextComponent::text("New title"));
        assert_eq!(objective.render_type, RenderType::Hearts);
        assert!(objective.display_auto_update);
        assert_eq!(objective.number_format, Some(NumberFormat::Blank));
        assert_eq!(objective.criterion, "dummy");
    }

    #[test]
    fn number_format_always_confirms_even_when_unchanged() {
        let mut scoreboard = scoreboard();
        let packets = Packets::default();
        for format in [
            None,
            Some(NumberFormat::Blank),
            Some(NumberFormat::Blank),
            None,
            None,
        ] {
            let key = if format.is_some() {
                "commands.scoreboard.objectives.modify.objectiveFormat.set"
            } else {
                "commands.scoreboard.objectives.modify.objectiveFormat.clear"
            };
            let feedback = Modification::NumberFormat(format.clone())
                .apply(&mut scoreboard, &packets, "test")
                .unwrap()
                .unwrap();
            assert_eq!(serde_json::to_value(feedback).unwrap()["translate"], key);
            assert_eq!(
                scoreboard.get_objective("test").unwrap().number_format,
                format
            );
        }
        assert_eq!(packets.0.lock().unwrap().len(), 5);
    }

    #[test]
    fn missing_objective_is_rejected_without_changing_the_scoreboard() {
        let mut scoreboard = scoreboard();
        let error = Modification::RenderType(RenderType::Hearts)
            .apply(&mut scoreboard, &NoTarget, "missing")
            .unwrap_err();
        assert!(error.is(&OBJECTIVE_NOT_FOUND_ERROR));
        assert_eq!(scoreboard.get_objectives().len(), 1);
        assert_eq!(
            scoreboard.get_objective("test").unwrap().render_type,
            RenderType::Integer
        );
    }

    #[test]
    fn auto_update_only_changes_display_on_a_score_write_with_an_entity_name() {
        let mut scoreboard = scoreboard();
        scoreboard.set_score_value(&NoTarget, "player", "test", 7);
        let display = TextComponent::text("Named Player");
        scoreboard.set_score_value_with_display(&NoTarget, "player", "test", 7, Some(&display));
        assert!(
            scoreboard
                .get_score("player", "test")
                .unwrap()
                .display_name
                .is_none()
        );

        Modification::DisplayAutoUpdate(true)
            .apply(&mut scoreboard, &NoTarget, "test")
            .unwrap();
        assert!(
            scoreboard
                .get_score("player", "test")
                .unwrap()
                .display_name
                .is_none()
        );
        scoreboard.set_score_value_with_display(&NoTarget, "player", "test", 7, Some(&display));
        assert_eq!(
            scoreboard
                .get_score("player", "test")
                .unwrap()
                .display_name
                .as_ref(),
            Some(&display)
        );

        scoreboard.set_score_value_with_display(&NoTarget, "player", "test", 8, None);
        assert_eq!(
            scoreboard
                .get_score("player", "test")
                .unwrap()
                .display_name
                .as_ref(),
            Some(&display)
        );
        Modification::DisplayAutoUpdate(false)
            .apply(&mut scoreboard, &NoTarget, "test")
            .unwrap();
        scoreboard.set_score_value_with_display(
            &NoTarget,
            "player",
            "test",
            9,
            Some(&TextComponent::text("Renamed")),
        );
        assert_eq!(
            scoreboard
                .get_score("player", "test")
                .unwrap()
                .display_name
                .as_ref(),
            Some(&display)
        );
    }

    #[test]
    fn operations_update_entity_displays_only_when_their_scores_are_written() {
        use super::super::PlayersOperationExecutor;
        use crate::command::argument_types::{
            operation::ScoreboardOperation, score_holder::ResolvedScoreHolder,
        };

        let mut scoreboard = scoreboard();
        Modification::DisplayAutoUpdate(true)
            .apply(&mut scoreboard, &NoTarget, "test")
            .unwrap();
        let target = [ResolvedScoreHolder {
            name: "target".into(),
            display_name: TextComponent::text("Target"),
            is_entity: true,
        }];
        let source = [ResolvedScoreHolder {
            name: "source".into(),
            display_name: TextComponent::text("Source"),
            is_entity: true,
        }];
        scoreboard.set_score_value(&NoTarget, "source", "test", 7);
        PlayersOperationExecutor::apply(
            &mut scoreboard,
            &NoTarget,
            &target,
            "test",
            ScoreboardOperation::Assign,
            &source,
            "test",
        )
        .unwrap();
        assert_eq!(
            scoreboard.get_score("target", "test").unwrap().display_name,
            Some(TextComponent::text("Target"))
        );
        assert!(
            scoreboard
                .get_score("source", "test")
                .unwrap()
                .display_name
                .is_none()
        );
        PlayersOperationExecutor::apply(
            &mut scoreboard,
            &NoTarget,
            &target,
            "test",
            ScoreboardOperation::Swap,
            &source,
            "test",
        )
        .unwrap();
        assert_eq!(
            scoreboard.get_score("source", "test").unwrap().display_name,
            Some(TextComponent::text("Source"))
        );
        let wildcard_holder = ResolvedScoreHolder {
            name: "source".into(),
            display_name: TextComponent::text("Renamed Source"),
            is_entity: false,
        };
        wildcard_holder.set_score_value(&mut scoreboard, &NoTarget, "test", 8);
        assert_eq!(
            scoreboard.get_score("source", "test").unwrap().display_name,
            Some(TextComponent::text("Source"))
        );
    }
}
