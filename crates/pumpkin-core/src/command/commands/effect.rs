use crate::plugin::api::events::entity::EffectCause;
use pumpkin_data::effect::StatusEffect;
use pumpkin_data::potion::Effect;
use pumpkin_data::translation;
use pumpkin_util::PermissionLvl;
use pumpkin_util::permission::{Permission, PermissionDefault, PermissionRegistry};
use pumpkin_util::text::TextComponent;
use std::sync::Arc;

use crate::command::argument_builder::{ArgumentBuilder, argument, command, literal};
use crate::command::argument_types::core::bool::BoolArgumentType;
use crate::command::argument_types::core::integer::IntegerArgumentType;
use crate::command::argument_types::entity::EntityArgumentType;
use crate::command::argument_types::resource_or_tag::{
    MOB_EFFECT_REGISTRY, ResourceOrTag, ResourceOrTagArgument,
};
use crate::command::context::command_context::CommandContext;
use crate::command::errors::command_syntax_error::CommandSyntaxError;
use crate::command::errors::error_types::CommandErrorType;
use crate::command::node::dispatcher::CommandDispatcher;
use crate::command::node::{CommandExecutor, CommandExecutorResult};
use crate::entity::EntityBase;
use crate::entity::effects::INFINITE_DURATION;

const DESCRIPTION: &str = "Adds or removes the status effects of players and other entities.";
const PERMISSION: &str = "minecraft:command.effect";

const ERROR_NO_EFFECTS: CommandErrorType<0> = CommandErrorType::new(
    translation::java::COMMANDS_EFFECT_NO_EFFECTS,
    translation::java::COMMANDS_EFFECT_NO_EFFECTS,
);

const ERROR_GIVE_FAILED: CommandErrorType<2> = CommandErrorType::new(
    translation::java::COMMANDS_EFFECT_GIVE_FAILED_SINGLE,
    translation::java::COMMANDS_EFFECT_GIVE_FAILED_SINGLE,
);

const ERROR_GIVE_FAILED_MULTIPLE: CommandErrorType<2> = CommandErrorType::new(
    translation::java::COMMANDS_EFFECT_GIVE_FAILED_MULTIPLE,
    translation::java::COMMANDS_EFFECT_GIVE_FAILED_MULTIPLE,
);

const ERROR_CLEAR_EVERYTHING_FAILED: CommandErrorType<0> = CommandErrorType::new(
    translation::java::COMMANDS_EFFECT_CLEAR_EVERYTHING_FAILED,
    translation::java::COMMANDS_EFFECT_CLEAR_EVERYTHING_FAILED,
);

const ERROR_CLEAR_SPECIFIC_FAILED: CommandErrorType<1> = CommandErrorType::new(
    translation::java::COMMANDS_EFFECT_CLEAR_SPECIFIC_FAILED_SINGLE,
    translation::java::COMMANDS_EFFECT_CLEAR_SPECIFIC_FAILED_SINGLE,
);

const ERROR_CLEAR_SPECIFIC_FAILED_MULTIPLE: CommandErrorType<1> = CommandErrorType::new(
    translation::java::COMMANDS_EFFECT_CLEAR_SPECIFIC_FAILED_MULTIPLE,
    translation::java::COMMANDS_EFFECT_CLEAR_SPECIFIC_FAILED_MULTIPLE,
);

fn get_mob_effect(context: &CommandContext) -> Result<&'static StatusEffect, CommandSyntaxError> {
    let effect = context.get_argument::<ResourceOrTag>("effect")?;
    effect
        .mob_effect()
        .ok_or_else(|| ERROR_NO_EFFECTS.create_without_context())
}

const fn compute_duration_in_ticks(seconds: Option<i32>, instantaneous: bool) -> i32 {
    match seconds {
        Some(seconds) if instantaneous || seconds == INFINITE_DURATION => seconds,
        Some(seconds) => seconds * 20,
        None if instantaneous => 1,
        None => 600,
    }
}

struct EffectResponse<'a> {
    only_target: Option<&'a Arc<dyn EntityBase>>,
    target_count: usize,
    total: i32,
}

impl<'a> EffectResponse<'a> {
    fn non_zero(results: &[(&'a Arc<dyn EntityBase>, i32)]) -> Self {
        let applied: Vec<_> = results.iter().filter(|(_, value)| *value != 0).collect();
        Self {
            only_target: match applied.as_slice() {
                [(target, _)] => Some(*target),
                _ => None,
            },
            target_count: applied.len(),
            total: results.iter().map(|(_, value)| value).sum(),
        }
    }

    fn any(results: &[(&'a Arc<dyn EntityBase>, i32)]) -> Self {
        Self {
            only_target: match results {
                [(target, _)] => Some(*target),
                _ => None,
            },
            target_count: results.len(),
            total: results.iter().map(|(_, value)| value).sum(),
        }
    }
}

#[derive(Clone, Copy)]
enum Duration {
    Default,
    Specified,
    Infinite,
}

struct GiveExecutor {
    duration: Duration,
    has_amplifier: bool,
    has_hide_particles: bool,
}

impl CommandExecutor for GiveExecutor {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let targets = EntityArgumentType::get_entities(context, "targets")?;
        let effect = get_mob_effect(context)?;

        let seconds = match self.duration {
            Duration::Default => None,
            Duration::Specified => Some(IntegerArgumentType::get(context, "seconds")?),
            Duration::Infinite => Some(INFINITE_DURATION),
        };
        let duration_ticks = compute_duration_in_ticks(seconds, effect.instantaneous);

        let amplifier = if self.has_amplifier {
            IntegerArgumentType::get(context, "amplifier")? as u8
        } else {
            0
        };

        let hide_particles = if self.has_hide_particles {
            BoolArgumentType::get(context, "hideParticles")?
        } else {
            false
        };

        let mut results = Vec::with_capacity(targets.len());

        for target in &targets {
            let added = target.get_living_entity().is_some_and(|living| {
                living.add_effect_with_source(
                    Effect {
                        effect_type: effect,
                        duration: duration_ticks,
                        amplifier,
                        ambient: false,
                        show_particles: !hide_particles,
                        show_icon: !hide_particles,
                        blend: false,
                    },
                    context.source.entity.as_deref(),
                    EffectCause::Command,
                )
            });
            results.push((target, i32::from(added)));
        }

        let any = EffectResponse::any(&results);
        if any.total == 0 {
            let effect_count = TextComponent::text("1");
            return Err(if let Some(target) = any.only_target {
                ERROR_GIVE_FAILED
                    .create_without_context(effect_count, target.as_ref().get_display_name())
            } else {
                ERROR_GIVE_FAILED_MULTIPLE.create_without_context(
                    effect_count,
                    TextComponent::text(any.target_count.to_string()),
                )
            });
        }

        let response = EffectResponse::non_zero(&results);
        let effect_count = TextComponent::text(response.total.to_string());
        let message = if let Some(target) = response.only_target {
            TextComponent::translate_cross(
                translation::java::COMMANDS_EFFECT_GIVE_SUCCESS_SINGLE,
                translation::java::COMMANDS_EFFECT_GIVE_SUCCESS_SINGLE,
                [effect_count, target.as_ref().get_display_name()],
            )
        } else {
            TextComponent::translate_cross(
                translation::java::COMMANDS_EFFECT_GIVE_SUCCESS_MULTIPLE,
                translation::java::COMMANDS_EFFECT_GIVE_SUCCESS_MULTIPLE,
                [
                    effect_count,
                    TextComponent::text(response.target_count.to_string()),
                ],
            )
        };
        context.source.send_feedback(message, true);

        Ok(response.total)
    }
}

enum ClearMode {
    SelfAll,
    TargetsAll,
    TargetsSpecific,
}

struct ClearExecutor(ClearMode);

impl CommandExecutor for ClearExecutor {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let targets = match self.0 {
            ClearMode::SelfAll => vec![context.source.entity_or_err()?],
            ClearMode::TargetsAll | ClearMode::TargetsSpecific => {
                EntityArgumentType::get_entities(context, "targets")?
            }
        };

        match self.0 {
            ClearMode::SelfAll | ClearMode::TargetsAll => {
                let results: Vec<_> = targets
                    .iter()
                    .map(|target| {
                        let removed = target
                            .get_living_entity()
                            .is_some_and(|living| living.remove_all_effects(EffectCause::Command));
                        (target, i32::from(removed))
                    })
                    .collect();

                let response = EffectResponse::non_zero(&results);
                if response.total == 0 {
                    return Err(ERROR_CLEAR_EVERYTHING_FAILED.create_without_context());
                }
                let message = response.only_target.map_or_else(
                    || {
                        TextComponent::translate_cross(
                            translation::java::COMMANDS_EFFECT_CLEAR_EVERYTHING_SUCCESS_MULTIPLE,
                            translation::java::COMMANDS_EFFECT_CLEAR_EVERYTHING_SUCCESS_MULTIPLE,
                            [TextComponent::text(response.target_count.to_string())],
                        )
                    },
                    |target| {
                        TextComponent::translate_cross(
                            translation::java::COMMANDS_EFFECT_CLEAR_EVERYTHING_SUCCESS_SINGLE,
                            translation::java::COMMANDS_EFFECT_CLEAR_EVERYTHING_SUCCESS_SINGLE,
                            [target.as_ref().get_display_name()],
                        )
                    },
                );
                context.source.send_feedback(message, true);
                Ok(response.total)
            }
            ClearMode::TargetsSpecific => {
                let effect = get_mob_effect(context)?;
                let mut results = Vec::with_capacity(targets.len());
                for target in &targets {
                    let removed = target
                        .get_living_entity()
                        .is_some_and(|living| living.remove_effect(effect, EffectCause::Command));
                    results.push((target, i32::from(removed)));
                }

                let any = EffectResponse::any(&results);
                if any.total == 0 {
                    return Err(any.only_target.map_or_else(
                        || {
                            ERROR_CLEAR_SPECIFIC_FAILED_MULTIPLE.create_without_context(
                                TextComponent::text(any.target_count.to_string()),
                            )
                        },
                        |target| {
                            ERROR_CLEAR_SPECIFIC_FAILED
                                .create_without_context(target.as_ref().get_display_name())
                        },
                    ));
                }

                let response = EffectResponse::non_zero(&results);
                let effect_count = TextComponent::text(response.total.to_string());
                let message = if let Some(target) = response.only_target {
                    TextComponent::translate_cross(
                        translation::java::COMMANDS_EFFECT_CLEAR_SPECIFIC_SUCCESS_SINGLE,
                        translation::java::COMMANDS_EFFECT_CLEAR_SPECIFIC_SUCCESS_SINGLE,
                        [effect_count, target.as_ref().get_display_name()],
                    )
                } else {
                    TextComponent::translate_cross(
                        translation::java::COMMANDS_EFFECT_CLEAR_SPECIFIC_SUCCESS_MULTIPLE,
                        translation::java::COMMANDS_EFFECT_CLEAR_SPECIFIC_SUCCESS_MULTIPLE,
                        [
                            effect_count,
                            TextComponent::text(response.target_count.to_string()),
                        ],
                    )
                };
                context.source.send_feedback(message, true);

                Ok(response.total)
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

    let seconds_node = argument("seconds", IntegerArgumentType::new(1, 1_000_000))
        .executes(GiveExecutor {
            duration: Duration::Specified,
            has_amplifier: false,
            has_hide_particles: false,
        })
        .then(
            argument("amplifier", IntegerArgumentType::new(0, 255))
                .executes(GiveExecutor {
                    duration: Duration::Specified,
                    has_amplifier: true,
                    has_hide_particles: false,
                })
                .then(
                    argument("hideParticles", BoolArgumentType).executes(GiveExecutor {
                        duration: Duration::Specified,
                        has_amplifier: true,
                        has_hide_particles: true,
                    }),
                ),
        );

    let infinite_node = literal("infinite")
        .executes(GiveExecutor {
            duration: Duration::Infinite,
            has_amplifier: false,
            has_hide_particles: false,
        })
        .then(
            argument("amplifier", IntegerArgumentType::new(0, 255))
                .executes(GiveExecutor {
                    duration: Duration::Infinite,
                    has_amplifier: true,
                    has_hide_particles: false,
                })
                .then(
                    argument("hideParticles", BoolArgumentType).executes(GiveExecutor {
                        duration: Duration::Infinite,
                        has_amplifier: true,
                        has_hide_particles: true,
                    }),
                ),
        );

    let give_node = literal("give").then(
        argument("targets", EntityArgumentType::Entities).then(
            argument("effect", ResourceOrTagArgument(MOB_EFFECT_REGISTRY.clone()))
                .executes(GiveExecutor {
                    duration: Duration::Default,
                    has_amplifier: false,
                    has_hide_particles: false,
                })
                .then(seconds_node)
                .then(infinite_node),
        ),
    );

    let clear_node = literal("clear")
        .executes(ClearExecutor(ClearMode::SelfAll))
        .then(
            argument("targets", EntityArgumentType::Entities)
                .executes(ClearExecutor(ClearMode::TargetsAll))
                .then(
                    argument("effect", ResourceOrTagArgument(MOB_EFFECT_REGISTRY.clone()))
                        .executes(ClearExecutor(ClearMode::TargetsSpecific)),
                ),
        );

    dispatcher.register(
        command("effect", DESCRIPTION)
            .requires(PERMISSION)
            .then(clear_node)
            .then(give_node),
    );
}
