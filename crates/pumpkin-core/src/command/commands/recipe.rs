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
use crate::server::recipe::normalize_recipe_id;
use pumpkin_data::recipes::{
    RECIPES_COOKING, RECIPES_CRAFTING, RECIPES_SMITHING_TRANSFORM, RECIPES_SMITHING_TRIM,
    RECIPES_STONECUTTING,
};
use pumpkin_data::translation;
use pumpkin_protocol::codec::recipe::DynamicRecipe;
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
    "Nothing changed. The player already has those recipes",
);

static ERROR_TAKE_FAILED: CommandErrorType<0> = CommandErrorType::new(
    translation::java::COMMANDS_RECIPE_TAKE_FAILED,
    "Nothing changed. The player does not have those recipes",
);

fn collect_all_active_recipe_ids(server: &crate::server::Server) -> Vec<String> {
    let disabled = server.recipe_manager.get_disabled_vanilla_recipes();
    let mut ids = Vec::new();
    for r in RECIPES_CRAFTING {
        if r.is_recipe_book_displayable() && !disabled.is_disabled(r.recipe_id()) {
            ids.push(r.recipe_id().to_string());
        }
    }
    for r in RECIPES_COOKING {
        if !disabled.is_disabled(r.recipe_id()) {
            ids.push(r.recipe_id().to_string());
        }
    }
    for r in RECIPES_STONECUTTING {
        if !disabled.is_disabled(r.recipe_id) {
            ids.push(r.recipe_id.to_string());
        }
    }
    for r in RECIPES_SMITHING_TRIM {
        if !disabled.is_disabled(r.recipe_id) {
            ids.push(r.recipe_id.to_string());
        }
    }
    for r in RECIPES_SMITHING_TRANSFORM {
        if !disabled.is_disabled(r.recipe_id) {
            ids.push(r.recipe_id.to_string());
        }
    }
    for r in server.recipe_manager.get_dynamic_recipes_internal().iter() {
        if !matches!(
            r,
            DynamicRecipe::Brewing(_) | DynamicRecipe::SpecialCrafting(_)
        ) && let Some(id) = r.recipe_id()
        {
            ids.push(normalize_recipe_id(id));
        }
    }
    ids
}

struct RecipeSuggestionProvider;

impl SuggestionProvider for RecipeSuggestionProvider {
    fn suggest(
        &self,
        context: &CommandContext,
        mut builder: SuggestionsBuilder,
    ) -> SuggestionProviderResult {
        if let Some(server) = &context.source.server {
            for id in collect_all_active_recipe_ids(server) {
                builder = builder.suggest(id);
            }
        }
        builder.build()
    }
}

#[derive(Clone, Copy)]
enum RecipeAction {
    Give,
    Take,
}

struct RecipeExecutor {
    action: RecipeAction,
    all: bool,
}

impl CommandExecutor for RecipeExecutor {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let mut targets = EntityArgumentType::get_players(context, "targets")?;
        let recipe = if self.all {
            "*".to_string()
        } else {
            context.get_argument::<Identifier>("recipe")?.to_string()
        };
        let server = context.source.server.as_ref().ok_or_else(|| {
            ERROR_RECIPE_NOT_FOUND.create_without_context(TextComponent::text(recipe.clone()))
        })?;
        let ids = if self.all {
            match self.action {
                RecipeAction::Give => collect_all_active_recipe_ids(server),
                RecipeAction::Take => Vec::new(),
            }
        } else {
            let id = normalize_recipe_id(&recipe);
            let known = matches!(self.action, RecipeAction::Take)
                && targets.iter().any(|p| p.has_discovered_recipe(&id));
            if !known && !server.recipe_manager.recipe_exists(&id) {
                return Err(
                    ERROR_RECIPE_NOT_FOUND.create_without_context(TextComponent::text(recipe))
                );
            }
            vec![id]
        };

        let mut total = 0;
        targets.retain(|player| {
            let changed = match self.action {
                RecipeAction::Give => player.discover_recipes(server, &ids),
                RecipeAction::Take if self.all => {
                    player.undiscover_recipes(server, &player.get_discovered_recipes())
                }
                RecipeAction::Take => player.undiscover_recipes(server, &ids),
            };
            total += changed;
            changed > 0
        });
        let (single, multiple, error) = match self.action {
            RecipeAction::Give => (
                translation::java::COMMANDS_RECIPE_GIVE_SUCCESS_SINGLE,
                translation::java::COMMANDS_RECIPE_GIVE_SUCCESS_MULTIPLE,
                &ERROR_GIVE_FAILED,
            ),
            RecipeAction::Take => (
                translation::java::COMMANDS_RECIPE_TAKE_SUCCESS_SINGLE,
                translation::java::COMMANDS_RECIPE_TAKE_SUCCESS_MULTIPLE,
                &ERROR_TAKE_FAILED,
            ),
        };
        let (key, target) = match targets.as_slice() {
            [] => return Err(error.create_without_context()),
            [player] => (single, player.get_display_name()),
            players => (multiple, TextComponent::text(players.len().to_string())),
        };
        let msg = TextComponent::translate_cross(
            key,
            key,
            [TextComponent::text(total.to_string()), target],
        );
        context.source.send_feedback(msg, true);
        Ok(total as i32)
    }
}

pub fn register(dispatcher: &mut CommandDispatcher, registry: &PermissionRegistry) {
    registry.register_permission_or_panic(Permission::new(
        PERMISSION,
        DESCRIPTION,
        PermissionDefault::Op(PermissionLvl::Two),
    ));

    let mut builder = command("recipe", DESCRIPTION).requires(PERMISSION);
    for (name, action) in [("give", RecipeAction::Give), ("take", RecipeAction::Take)] {
        builder = builder.then(
            literal(name).then(
                argument("targets", EntityArgumentType::Players)
                    .then(literal("*").executes(RecipeExecutor { action, all: true }))
                    .then(
                        argument(
                            "recipe",
                            RegistryIdArgumentType::resource_key(Identifier::vanilla_static(
                                "recipe",
                            )),
                        )
                        .suggests(RecipeSuggestionProvider)
                        .executes(RecipeExecutor { action, all: false }),
                    ),
            ),
        );
    }
    dispatcher.register(builder);
}
