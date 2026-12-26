use crate::command::argument_builder::{ArgumentBuilder, argument, command, literal};
use crate::command::argument_types::core::string::StringArgumentType;
use crate::command::argument_types::entity::EntityArgumentType;
use crate::command::argument_types::resource_key::{ADVANCEMENT_REGISTRY, ResourceKeyArgument};
use crate::command::context::command_context::CommandContext;
use crate::command::context::command_source::CommandSource;
use crate::command::errors::command_syntax_error::CommandSyntaxError;
use crate::command::errors::error_types::CommandErrorType;
use crate::command::node::dispatcher::CommandDispatcher;
use crate::command::node::{CommandExecutor, CommandExecutorResult};
use crate::command::suggestion::provider::{SuggestionProvider, SuggestionProviderResult};
use crate::command::suggestion::suggestions::SuggestionsBuilder;
use crate::entity::EntityBase;
use crate::entity::player::Player;
use crate::entity::player::advancement::{AdvancementAward, PlayerAdvancement};
use pumpkin_data::advancement_definition::{
    AdvancementDefinition as Advancement, AdvancementDefinitions,
};
use pumpkin_data::translation;
use pumpkin_util::PermissionLvl;
use pumpkin_util::permission::{Permission, PermissionDefault, PermissionRegistry};
use pumpkin_util::text::TextComponent;
use std::sync::Arc;

const NAME: &str = "advancement";
const DESCRIPTION: &str = "manage advancement of players";
const PERMISSION: &str = "minecraft:command.advancement";

const ARG_TARGETS: &str = "targets";
const ARG_ADVANCEMENT: &str = "advancement";
const ARG_CRITERION: &str = "criterion";

const ERROR_CRITERION_NOT_FOUND: CommandErrorType<2> = CommandErrorType::new(
    translation::java::COMMANDS_ADVANCEMENT_CRITERIONNOTFOUND,
    translation::java::COMMANDS_ADVANCEMENT_CRITERIONNOTFOUND,
);
const ERROR_GRANT_ONE_TO_ONE: CommandErrorType<2> = CommandErrorType::new(
    translation::java::COMMANDS_ADVANCEMENT_GRANT_ONE_TO_ONE_FAILURE,
    translation::java::COMMANDS_ADVANCEMENT_GRANT_ONE_TO_ONE_FAILURE,
);
const ERROR_REVOKE_ONE_TO_ONE: CommandErrorType<2> = CommandErrorType::new(
    translation::java::COMMANDS_ADVANCEMENT_REVOKE_ONE_TO_ONE_FAILURE,
    translation::java::COMMANDS_ADVANCEMENT_REVOKE_ONE_TO_ONE_FAILURE,
);
const ERROR_GRANT_ONE_TO_MANY: CommandErrorType<2> = CommandErrorType::new(
    translation::java::COMMANDS_ADVANCEMENT_GRANT_ONE_TO_MANY_FAILURE,
    translation::java::COMMANDS_ADVANCEMENT_GRANT_ONE_TO_MANY_FAILURE,
);
const ERROR_REVOKE_ONE_TO_MANY: CommandErrorType<2> = CommandErrorType::new(
    translation::java::COMMANDS_ADVANCEMENT_REVOKE_ONE_TO_MANY_FAILURE,
    translation::java::COMMANDS_ADVANCEMENT_REVOKE_ONE_TO_MANY_FAILURE,
);
const ERROR_GRANT_MANY_TO_ONE: CommandErrorType<2> = CommandErrorType::new(
    translation::java::COMMANDS_ADVANCEMENT_GRANT_MANY_TO_ONE_FAILURE,
    translation::java::COMMANDS_ADVANCEMENT_GRANT_MANY_TO_ONE_FAILURE,
);
const ERROR_REVOKE_MANY_TO_ONE: CommandErrorType<2> = CommandErrorType::new(
    translation::java::COMMANDS_ADVANCEMENT_REVOKE_MANY_TO_ONE_FAILURE,
    translation::java::COMMANDS_ADVANCEMENT_REVOKE_MANY_TO_ONE_FAILURE,
);
const ERROR_GRANT_MANY_TO_MANY: CommandErrorType<2> = CommandErrorType::new(
    translation::java::COMMANDS_ADVANCEMENT_GRANT_MANY_TO_MANY_FAILURE,
    translation::java::COMMANDS_ADVANCEMENT_GRANT_MANY_TO_MANY_FAILURE,
);
const ERROR_REVOKE_MANY_TO_MANY: CommandErrorType<2> = CommandErrorType::new(
    translation::java::COMMANDS_ADVANCEMENT_REVOKE_MANY_TO_MANY_FAILURE,
    translation::java::COMMANDS_ADVANCEMENT_REVOKE_MANY_TO_MANY_FAILURE,
);

const ERROR_GRANT_CRITERION_TO_ONE_FAILURE: CommandErrorType<3> = CommandErrorType::new(
    translation::java::COMMANDS_ADVANCEMENT_GRANT_CRITERION_TO_ONE_FAILURE,
    translation::java::COMMANDS_ADVANCEMENT_GRANT_CRITERION_TO_ONE_FAILURE,
);

const ERROR_REVOKE_CRITERION_TO_ONE_FAILURE: CommandErrorType<3> = CommandErrorType::new(
    translation::java::COMMANDS_ADVANCEMENT_REVOKE_CRITERION_TO_ONE_FAILURE,
    translation::java::COMMANDS_ADVANCEMENT_REVOKE_CRITERION_TO_ONE_FAILURE,
);

const ERROR_GRANT_CRITERION_TO_MANY_FAILURE: CommandErrorType<3> = CommandErrorType::new(
    translation::java::COMMANDS_ADVANCEMENT_GRANT_CRITERION_TO_MANY_FAILURE,
    translation::java::COMMANDS_ADVANCEMENT_GRANT_CRITERION_TO_MANY_FAILURE,
);

const ERROR_REVOKE_CRITERION_TO_MANY_FAILURE: CommandErrorType<3> = CommandErrorType::new(
    translation::java::COMMANDS_ADVANCEMENT_REVOKE_CRITERION_TO_MANY_FAILURE,
    translation::java::COMMANDS_ADVANCEMENT_REVOKE_CRITERION_TO_MANY_FAILURE,
);

#[derive(Clone, Copy)]
pub enum Action {
    Grant,
    Revoke,
}

impl Action {
    /// inner function that directly take the locked [`PlayerAdvancement`]
    fn perform_single_inner(
        self,
        guard: &mut PlayerAdvancement,
        advancement: &Arc<Advancement>,
    ) -> (bool, AdvancementAward) {
        let Some(advancement) = guard.definitions.definitions.get(&advancement.id).cloned() else {
            return (false, AdvancementAward::default());
        };
        match self {
            Self::Grant => {
                let progress = guard
                    .progress
                    .get_mut_or_start_progress(advancement.as_ref());
                if progress.is_done() {
                    return (false, AdvancementAward::default());
                }
                let criteria: Vec<Arc<str>> = progress.get_remaining_criteria().collect();
                let mut result = AdvancementAward::default();
                for criterion in criteria {
                    result = result.combine(guard.award_definition(&advancement, &criterion));
                }
                (result.awarded(), result)
            }
            Self::Revoke => {
                let revoked = guard.revoke_advancement_definition(&advancement);
                (revoked, AdvancementAward::default())
            }
        }
    }

    fn perform_single(self, player: &Arc<Player>, advancement: &Arc<Advancement>) -> bool {
        let (performed, result) = {
            let mut guard = player
                .advancements
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            self.perform_single_inner(&mut guard, advancement)
        };

        if matches!(self, Self::Grant) {
            PlayerAdvancement::finish_definition_award(player, advancement, &result);
        }
        performed
    }

    /// Performs the action (grant or revoke) on multiple advancements for a single player.
    ///
    /// This method applies the current action to each advancement in the provided slice for the
    /// specified player. It locks the player's advancements and processes each advancement
    /// sequentially, collecting the count of successful operations.
    ///
    /// # Arguments
    ///
    /// * `player` - The player whose advancements will be modified
    /// * `advancements` - A slice of advancements to apply the action to
    /// * `show_advancement` - A flag to control advancement notification display (currently unused)
    ///
    /// # Returns
    ///
    /// Returns the number of advancements successfully modified. An advancement is counted as
    /// successful if [`perform_single_inner`] returns `true`
    fn perform(
        self,
        player: &Arc<Player>,
        advancements: &[Arc<Advancement>],
        show_advancement: bool,
    ) -> i32 {
        if !show_advancement {
            PlayerAdvancement::flush_dirty(player, true);
        }
        let count = advancements
            .iter()
            .filter(|advancement| self.perform_single(player, advancement))
            .count() as i32;
        if !show_advancement {
            PlayerAdvancement::flush_dirty(player, false);
        }
        count
    }

    fn perform_criterion(
        self,
        player: &Arc<Player>,
        advancement: &Arc<Advancement>,
        criterion: &str,
    ) -> bool {
        let (performed, result) = {
            let mut guard = player
                .advancements
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match self {
                Self::Grant => {
                    let result = guard.award_definition(advancement, criterion);
                    (result.awarded(), result)
                }
                Self::Revoke => (
                    guard.revoke_definition(advancement, criterion),
                    AdvancementAward::default(),
                ),
            }
        };

        if matches!(self, Self::Grant) {
            PlayerAdvancement::finish_definition_award(player, advancement, &result);
        }
        performed
    }

    /// return the corresponding key of the action
    const fn get_key(&self) -> &str {
        match self {
            Self::Grant => "commands.advancement.grant",
            Self::Revoke => "commands.advancement.revoke",
        }
    }
}
#[derive(Clone, Copy)]
#[allow(unused)]
enum Mode {
    Only,
    Through,
    From,
    Until,
    Everything,
}

impl Mode {
    const fn parents(self) -> bool {
        match self {
            Self::Only | Self::From => false,
            Self::Through | Self::Until | Self::Everything => true,
        }
    }

    const fn children(self) -> bool {
        match self {
            Self::Only | Self::Until => false,
            Self::Through | Self::From | Self::Everything => true,
        }
    }
}

/// Retrieves a collection of advancements based on the target advancement and traversal mode.
///
/// This function builds a list of advancements by traversing the advancement tree according to
/// the specified mode. The traversal can include parent advancements, child advancements, or both,
/// depending on the mode selected.
///
/// # Arguments
///
/// * `target` - The advancement to use as the starting point for traversal
/// * `mode` - The traversal mode that determines which advancements to include:
///   - `Mode::Only` - Returns only the target advancement
///   - `Mode::From` - Returns the target and all its descendants
///   - `Mode::Until` - Returns the target and all its ancestors
///   - `Mode::Through` - Returns the target and both ancestors and descendants
///   - `Mode::Everything` - Returns the target and all ancestors and descendants (never used)
///
/// # Returns
///
/// A vector of references to advancements matching the specified mode. If the target advancement
/// is not found in the tree, a vector containing only the target is returned.
fn get_advancements(
    tree: &AdvancementDefinitions,
    target: Arc<Advancement>,
    mode: Mode,
) -> Vec<Arc<Advancement>> {
    let mut result = Vec::new();
    if let Some(node) = tree.nodes.get(&target.id) {
        if mode.parents() {
            let mut parent = node.parent.as_ref();
            while let Some(id) = parent {
                if let Some(definition) = tree.definitions.get(id) {
                    result.push(definition.clone());
                }
                parent = tree.nodes.get(id).and_then(|node| node.parent.as_ref());
            }
        }
        result.push(target.clone());
        if mode.children() {
            let mut pending: Vec<_> = node.children.iter().rev().collect();
            while let Some(id) = pending.pop() {
                if let Some(definition) = tree.definitions.get(id) {
                    result.push(definition.clone());
                }
                if let Some(node) = tree.nodes.get(id) {
                    pending.extend(node.children.iter().rev());
                }
            }
        }
    } else {
        result.push(target);
    }
    result
}

#[inline]
fn perform_and_show(
    context: &CommandSource,
    players: &[Arc<Player>],
    action: Action,
    advancements: &[Arc<Advancement>],
) -> Result<i32, CommandSyntaxError> {
    perform(context, players, action, advancements, true)
}

/// Performs a batch action (grant or revoke) on multiple advancements for multiple players.
///
/// This function iterates through each player and applies the specified action to all provided
/// advancements. It automatically handles error messaging based on the number of players and
/// advancements involved.
///
/// # Arguments
///
/// * `context` - The command source context for sending feedback
/// * `targets` - The players to apply the action to
/// * `action` - The action to perform on each advancement (Grant or Revoke)
/// * `advancements` - A slice of advancements to apply the action to
/// * `show_advancement` - Whether to show advancement notifications to players
///
/// # Returns
///
/// Returns `Ok(count)` with the total number of advancements successfully granted/revoked across
/// all players.
///
/// Returns `Err` with an appropriate localized error message if no operations succeeded. The
/// error message varies based on:
/// - Whether one or many players were targeted
/// - Whether one or many advancements were involved
/// - The type of action (Grant or Revoke)
fn perform(
    context: &CommandSource,
    targets: &[Arc<Player>],
    action: Action,
    advancements: &[Arc<Advancement>],
    show_advancement: bool,
) -> Result<i32, CommandSyntaxError> {
    let mut advancement_count = 0;
    let mut player_count = 0;
    for player in targets {
        let changed = action.perform(player, advancements, show_advancement);
        if changed > 0 {
            player_count += 1;
        }
        advancement_count += changed;
    }
    if advancement_count == 0 {
        return if let [first_advancement] = advancements {
            if let [first_player] = targets {
                Err(match action {
                    Action::Grant => &ERROR_GRANT_ONE_TO_ONE,
                    Action::Revoke => &ERROR_REVOKE_ONE_TO_ONE,
                }
                .create_without_context_args_slice(&[
                    first_advancement.name(),
                    first_player.get_display_name(),
                ]))
            } else {
                Err(match action {
                    Action::Grant => &ERROR_GRANT_ONE_TO_MANY,
                    Action::Revoke => &ERROR_REVOKE_ONE_TO_MANY,
                }
                .create_without_context_args_slice(&[
                    first_advancement.name(),
                    TextComponent::text(targets.len().to_string()),
                ]))
            }
        } else if let [first_player] = targets {
            Err(match action {
                Action::Grant => &ERROR_GRANT_MANY_TO_ONE,
                Action::Revoke => &ERROR_REVOKE_MANY_TO_ONE,
            }
            .create_without_context_args_slice(&[
                TextComponent::text(advancements.len().to_string()),
                first_player.get_display_name(),
            ]))
        } else {
            Err(match action {
                Action::Grant => &ERROR_GRANT_MANY_TO_MANY,
                Action::Revoke => &ERROR_REVOKE_MANY_TO_MANY,
            }
            .create_without_context_args_slice(&[
                TextComponent::text(advancements.len().to_string()),
                TextComponent::text(targets.len().to_string()),
            ]))
        };
    }
    let translate = if let [first_advancement] = advancements {
        if let [first_player] = targets {
            TextComponent::translate(
                format!("{}.one.to.one.success", action.get_key()),
                [first_advancement.name(), first_player.get_display_name()],
            )
        } else {
            TextComponent::translate(
                format!("{}.one.to.many.success", action.get_key()),
                [
                    first_advancement.name(),
                    TextComponent::text(player_count.to_string()),
                ],
            )
        }
    } else if let [first] = targets {
        TextComponent::translate(
            format!("{}.many.to.one.success", action.get_key()),
            [
                TextComponent::text(advancement_count.to_string()),
                first.get_display_name(),
            ],
        )
    } else {
        TextComponent::translate(
            format!("{}.many.to.many.success", action.get_key()),
            [
                TextComponent::text(advancement_count.to_string()),
                TextComponent::text(player_count.to_string()),
            ],
        )
    };
    context.send_feedback(translate, true);
    Ok(advancement_count)
}

/// Performs an action (grant or revoke) on a specific advancement criterion for multiple players.
///
/// This function attempts to apply the specified action to a criterion of an advancement for each
/// of the given players. It handles error reporting based on the number of successful operations
/// and provides feedback to the command source.
///
/// # Arguments
///
/// * `context` - The command source context for sending feedback
/// * `targets` - The players to apply the action to
/// * `action` - The action to perform (Grant or Revoke)
/// * `advancement` - The advancement containing the criterion
/// * `criterion` - The specific criterion name to operate on
///
/// # Returns
///
/// Returns `Ok(count)` with the number of successful operations if at least one succeeded.
/// Returns `Err` with an appropriate error message if:
/// - The criterion doesn't exist in the advancement
/// - No operations succeeded
pub fn perform_criterion(
    context: &CommandSource,
    targets: &[Arc<Player>],
    action: Action,
    advancement: &Arc<Advancement>,
    criterion: &str,
) -> Result<i32, CommandSyntaxError> {
    if !advancement.criteria.contains_key(criterion) {
        return Err(
            ERROR_CRITERION_NOT_FOUND.create_without_context_args_slice(&[
                advancement.name(),
                TextComponent::text(criterion.to_owned()),
            ]),
        );
    }

    let count = targets
        .iter()
        .map(|player| action.perform_criterion(player, advancement, criterion))
        .filter(|&success| success)
        .count() as i32;

    if count == 0 {
        if let [first_player] = targets {
            Err(match action {
                Action::Grant => &ERROR_GRANT_CRITERION_TO_ONE_FAILURE,
                Action::Revoke => &ERROR_REVOKE_CRITERION_TO_ONE_FAILURE,
            }
            .create_without_context_args_slice(&[
                TextComponent::text(criterion.to_owned()),
                advancement.name(),
                first_player.get_display_name(),
            ]))
        } else {
            Err(match action {
                Action::Grant => &ERROR_GRANT_CRITERION_TO_MANY_FAILURE,
                Action::Revoke => &ERROR_REVOKE_CRITERION_TO_MANY_FAILURE,
            }
            .create_without_context_args_slice(&[
                TextComponent::text(criterion.to_owned()),
                advancement.name(),
                TextComponent::text(targets.len().to_string()),
            ]))
        }
    } else {
        let translate = if let [first_player] = targets {
            TextComponent::translate(
                format!("{}.criterion.to.one.success", action.get_key()),
                [
                    TextComponent::text(criterion.to_owned()),
                    advancement.name(),
                    first_player.get_display_name(),
                ],
            )
        } else {
            TextComponent::translate(
                format!("{}.criterion.to.many.success", action.get_key()),
                [
                    TextComponent::text(criterion.to_owned()),
                    advancement.name(),
                    TextComponent::text(count.to_string()),
                ],
            )
        };
        context.send_feedback(translate, true);
        Ok(count)
    }
}

/// use for when a criterion is specified to on grant/revoke this criterion
struct OnlyAdvancementCriterionExecutor {
    action: Action,
}

impl CommandExecutor for OnlyAdvancementCriterionExecutor {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let action = self.action;
        perform_criterion(
            &context.source,
            &EntityArgumentType::get_players(context, ARG_TARGETS)?,
            action,
            &ResourceKeyArgument::get_advancement(context, ARG_ADVANCEMENT)?,
            StringArgumentType::get(context, ARG_CRITERION)?,
        )
    }
}

/// use to grant/revoke advancement depending on the selected `mode`
struct AdvancementExecutor {
    action: Action,
    mode: Mode,
}

impl CommandExecutor for AdvancementExecutor {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let action = self.action;
        let mode = self.mode;
        perform_and_show(
            &context.source,
            &EntityArgumentType::get_players(context, ARG_TARGETS)?,
            action,
            &get_advancements(
                &context.server().advancement_manager.definitions.load(),
                ResourceKeyArgument::get_advancement(context, ARG_ADVANCEMENT)?,
                mode,
            ),
        )
    }
}

/// suggest the corresponding criterion of the specified advancement
struct CriterionSuggestionProvider;

impl SuggestionProvider for CriterionSuggestionProvider {
    fn suggest(
        &self,
        context: &CommandContext,
        builder: SuggestionsBuilder,
    ) -> SuggestionProviderResult {
        let suggestion = ResourceKeyArgument::get_advancement(context, ARG_ADVANCEMENT)
            .ok()
            .map(|adv| {
                adv.criteria
                    .keys()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
            })
            .into_iter()
            .flatten();
        builder.filter_and_suggest_iter(suggestion).build()
    }
}

/// executor to grant/revoke every advancement to specified players
struct EveryAdvancementExecutor {
    action: Action,
    show_advancement: bool,
}

impl CommandExecutor for EveryAdvancementExecutor {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let action = self.action;
        let show_advancement = self.show_advancement;
        perform(
            &context.source,
            &EntityArgumentType::get_players(context, ARG_TARGETS)?,
            action,
            &context
                .server()
                .advancement_manager
                .definitions
                .load()
                .definitions
                .values()
                .cloned()
                .collect::<Vec<_>>(),
            show_advancement,
        )
    }
}

/// register the advancement command
pub fn register(dispatcher: &mut CommandDispatcher, registry: &PermissionRegistry) {
    registry.register_permission_or_panic(Permission::new(
        PERMISSION,
        DESCRIPTION,
        PermissionDefault::Op(PermissionLvl::Two),
    ));

    macro_rules! build_action {
        ($name:expr, $action:expr) => {
            literal($name).then(
                argument(ARG_TARGETS, EntityArgumentType::Players)
                    .then(
                        literal("only").then(
                            argument(ARG_ADVANCEMENT, ResourceKeyArgument(&ADVANCEMENT_REGISTRY))
                                .executes(AdvancementExecutor {
                                    action: $action,
                                    mode: Mode::Only,
                                })
                                .then(
                                    argument(ARG_CRITERION, StringArgumentType::GreedyPhrase)
                                        .suggests(CriterionSuggestionProvider)
                                        .executes(OnlyAdvancementCriterionExecutor {
                                            action: $action,
                                        }),
                                ),
                        ),
                    )
                    .then(
                        literal("from").then(
                            argument(ARG_ADVANCEMENT, ResourceKeyArgument(&ADVANCEMENT_REGISTRY))
                                .executes(AdvancementExecutor {
                                    action: $action,
                                    mode: Mode::From,
                                }),
                        ),
                    )
                    .then(
                        literal("until").then(
                            argument(ARG_ADVANCEMENT, ResourceKeyArgument(&ADVANCEMENT_REGISTRY))
                                .executes(AdvancementExecutor {
                                    action: $action,
                                    mode: Mode::Until,
                                }),
                        ),
                    )
                    .then(
                        literal("through").then(
                            argument(ARG_ADVANCEMENT, ResourceKeyArgument(&ADVANCEMENT_REGISTRY))
                                .executes(AdvancementExecutor {
                                    action: $action,
                                    mode: Mode::Through,
                                }),
                        ),
                    )
                    .then(literal("everything").executes(EveryAdvancementExecutor {
                        action: $action,
                        show_advancement: matches!($action, Action::Revoke),
                    })),
            )
        };
    }

    dispatcher.register(
        command(NAME, DESCRIPTION)
            .requires(PERMISSION)
            .then(build_action!("grant", Action::Grant))
            .then(build_action!("revoke", Action::Revoke)),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::advancement_data::AdvancementManager;
    use pumpkin_util::identifier::Identifier;

    #[test]
    fn advancement_disabled_grant_reports_no_change() -> Result<(), Box<dyn std::error::Error>> {
        let world = tempfile::tempdir()?;
        let manager = Arc::new(AdvancementManager::new(world.path(), false, false)?);
        let advancement = manager
            .get(&Identifier::parse("minecraft:story/root")?)
            .ok_or("missing root")?;
        let mut state = manager.new_player_advancement(uuid::Uuid::new_v4());
        let (performed, result) = Action::Grant.perform_single_inner(&mut state, &advancement);
        assert!(!performed);
        assert!(!result.awarded());
        assert!(!state.progress.map[&advancement.id].has_progress());
        Ok(())
    }

    #[test]
    fn advancement_command_repeated_grants_and_revokes() -> Result<(), Box<dyn std::error::Error>> {
        let world = tempfile::tempdir()?;
        let manager = Arc::new(AdvancementManager::new(world.path(), true, false)?);
        let advancement = Arc::new(Advancement::decode(
            Identifier::parse("example:alternative")?,
            r#"{"criteria":{"a":{"trigger":"impossible"},"b":{"trigger":"impossible"},"c":{"trigger":"impossible"}},"requirements":[["a","b"],["c"]]}"#,
        )?);
        let mut state = manager.new_player_advancement(uuid::Uuid::new_v4());
        state.rebind(Arc::new(
            AdvancementDefinitions::new([(advancement.id.clone(), advancement.clone())].into())
                .into(),
        ));
        assert!(
            !Action::Revoke
                .perform_single_inner(&mut state, &advancement)
                .0
        );
        assert!(state.award_definition(&advancement, "a").awarded());
        let timestamp = state.progress.map[&advancement.id].criteria["a"].0;
        let (performed, result) = Action::Grant.perform_single_inner(&mut state, &advancement);
        assert!(performed && result.completed());
        let progress = &state.progress.map[&advancement.id];
        assert_eq!(progress.criteria["a"].0, timestamp);
        assert!(progress.is_done());
        assert_eq!(progress.get_completed_criteria().count(), 3);
        assert!(
            !Action::Grant
                .perform_single_inner(&mut state, &advancement)
                .0
        );
        assert!(
            Action::Revoke
                .perform_single_inner(&mut state, &advancement)
                .0
        );
        assert!(!state.progress.map[&advancement.id].has_progress());
        assert!(!state.progress.map[&advancement.id].is_done());
        assert!(
            !Action::Revoke
                .perform_single_inner(&mut state, &advancement)
                .0
        );
        assert!(
            Action::Grant
                .perform_single_inner(&mut state, &advancement)
                .1
                .completed()
        );
        Ok(())
    }
}
