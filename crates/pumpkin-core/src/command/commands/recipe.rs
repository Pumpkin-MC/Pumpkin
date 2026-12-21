use crate::command::argument_builder::{ArgumentBuilder, argument, command, literal};
use crate::command::argument_types::entity::EntityArgumentType;
use crate::command::argument_types::registry_id::RegistryIdArgumentType;
use crate::command::context::command_context::CommandContext;
use crate::command::errors::error_types::CommandErrorType;
use crate::command::node::dispatcher::CommandDispatcher;
use crate::command::node::{CommandExecutor, CommandExecutorResult};
use crate::command::suggestion::provider::{SuggestionProvider, SuggestionProviderResult};
use crate::command::suggestion::suggestions::SuggestionsBuilder;
use crate::entity::EntityBase;
use pumpkin_data::translation;
use pumpkin_util::PermissionLvl;
use pumpkin_util::identifier::Identifier;
use pumpkin_util::permission::{Permission, PermissionDefault, PermissionRegistry};
use pumpkin_util::text::TextComponent;

const DESCRIPTION: &str = "Gives or takes player recipes.";
const PERMISSION: &str = "minecraft:command.recipe";

static ERROR_RECIPE_NOT_FOUND: CommandErrorType<1> =
    CommandErrorType::new(translation::java::RECIPE_NOTFOUND, "Unknown recipe: %s");

static ERROR_GIVE_FAILED: CommandErrorType<0> = CommandErrorType::new(
    translation::java::COMMANDS_RECIPE_GIVE_FAILED,
    "No recipes were unlocked",
);
static ERROR_TAKE_FAILED: CommandErrorType<0> = CommandErrorType::new(
    translation::java::COMMANDS_RECIPE_TAKE_FAILED,
    "No recipes were revoked",
);

struct RecipeSuggestionProvider;

impl SuggestionProvider for RecipeSuggestionProvider {
    fn suggest(
        &self,
        context: &CommandContext,
        mut builder: SuggestionsBuilder,
    ) -> SuggestionProviderResult {
        if let Some(server) = &context.source.server
            && let Some(recipes) = server
                .advancement_manager
                .definitions
                .load()
                .registry_entries
                .get("minecraft:recipe")
        {
            for recipe in recipes {
                builder = builder.suggest(recipe.to_string());
            }
        }
        builder.build()
    }
}

struct RecipeExecutor {
    all: bool,
    give: bool,
}

impl CommandExecutor for RecipeExecutor {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let targets = EntityArgumentType::get_players(context, "targets")?;
        let server = context.source.server.as_ref().ok_or_else(|| {
            ERROR_RECIPE_NOT_FOUND.create_without_context(TextComponent::text("*"))
        })?;
        let snapshot = server.advancement_manager.definitions.load_full();
        let recipes: Vec<_> = if self.all {
            snapshot
                .registry_entries
                .get("minecraft:recipe")
                .into_iter()
                .flatten()
                .cloned()
                .collect()
        } else {
            let recipe = context.get_argument::<Identifier>("recipe")?;
            if !snapshot.contains_registry_entry("minecraft:recipe", recipe) {
                return Err(ERROR_RECIPE_NOT_FOUND
                    .create_without_context(TextComponent::text(recipe.to_string())));
            }
            vec![recipe.clone()]
        };

        let count = targets
            .iter()
            .map(|player| {
                if self.give {
                    player.award_recipes(recipes.iter().cloned())
                } else {
                    player.revoke_recipes(recipes.iter().cloned())
                }
            })
            .sum::<usize>();
        if count == 0 {
            return Err(if self.give {
                ERROR_GIVE_FAILED.create_without_context()
            } else {
                ERROR_TAKE_FAILED.create_without_context()
            });
        }
        let count_text = TextComponent::text(count.to_string());
        let message = if let [player] = targets.as_slice() {
            let key = if self.give {
                translation::java::COMMANDS_RECIPE_GIVE_SUCCESS_SINGLE
            } else {
                translation::java::COMMANDS_RECIPE_TAKE_SUCCESS_SINGLE
            };
            TextComponent::translate_cross(key, key, [count_text, player.get_display_name()])
        } else {
            let key = if self.give {
                translation::java::COMMANDS_RECIPE_GIVE_SUCCESS_MULTIPLE
            } else {
                translation::java::COMMANDS_RECIPE_TAKE_SUCCESS_MULTIPLE
            };
            TextComponent::translate_cross(
                key,
                key,
                [count_text, TextComponent::text(targets.len().to_string())],
            )
        };
        context.source.send_feedback(message, true);
        Ok(i32::try_from(count).unwrap_or(i32::MAX))
    }
}

pub fn register(dispatcher: &mut CommandDispatcher, registry: &PermissionRegistry) {
    registry.register_permission_or_panic(Permission::new(
        PERMISSION,
        DESCRIPTION,
        PermissionDefault::Op(PermissionLvl::Two),
    ));

    let builder = command("recipe", DESCRIPTION)
        .requires(PERMISSION)
        .then(
            literal("give").then(
                argument("targets", EntityArgumentType::Players)
                    .then(literal("*").executes(RecipeExecutor {
                        all: true,
                        give: true,
                    }))
                    .then(
                        argument(
                            "recipe",
                            RegistryIdArgumentType::resource_key(Identifier::vanilla_static(
                                "recipe",
                            )),
                        )
                        .suggests(RecipeSuggestionProvider)
                        .executes(RecipeExecutor {
                            all: false,
                            give: true,
                        }),
                    ),
            ),
        )
        .then(
            literal("take").then(
                argument("targets", EntityArgumentType::Players)
                    .then(literal("*").executes(RecipeExecutor {
                        all: true,
                        give: false,
                    }))
                    .then(
                        argument(
                            "recipe",
                            RegistryIdArgumentType::resource_key(Identifier::vanilla_static(
                                "recipe",
                            )),
                        )
                        .suggests(RecipeSuggestionProvider)
                        .executes(RecipeExecutor {
                            all: false,
                            give: false,
                        }),
                    ),
            ),
        );

    dispatcher.register(builder);
}
