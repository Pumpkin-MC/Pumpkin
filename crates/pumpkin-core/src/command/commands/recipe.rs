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
use pumpkin_protocol::codec::var_int::VarInt;
use pumpkin_protocol::java::client::play::{
    CRecipeBookRemove, resolve_recipe_book_display_ids, vanilla_recipe_book_display_count,
};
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

fn get_recipe_id(recipe: &DynamicRecipe) -> String {
    recipe.recipe_id().map_or_else(
        || match recipe {
            DynamicRecipe::Crafting(
                pumpkin_protocol::codec::recipe::OwnedCraftingRecipe::Shaped { result, .. }
                | pumpkin_protocol::codec::recipe::OwnedCraftingRecipe::Shapeless { result, .. }
                | pumpkin_protocol::codec::recipe::OwnedCraftingRecipe::Transmute { result, .. },
            ) => result.item_id.clone(),
            _ => String::new(),
        },
        str::to_string,
    )
}

fn collect_all_active_recipe_ids(server: &crate::server::Server) -> Vec<String> {
    let disabled = server.recipe_manager.get_disabled_vanilla_recipes();
    let mut ids = Vec::new();
    for r in RECIPES_CRAFTING {
        if !disabled.is_disabled(r.recipe_id()) {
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
        let id = get_recipe_id(r);
        if !id.is_empty() {
            ids.push(normalize_recipe_id(&id));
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

struct RecipeGiveExecutor {
    all: bool,
}

impl CommandExecutor for RecipeGiveExecutor {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let targets = EntityArgumentType::get_players(context, "targets")?;
        let recipe_str = if self.all {
            "*".to_string()
        } else {
            context.get_argument::<Identifier>("recipe")?.to_string()
        };

        let server = context.source.server.as_ref().ok_or_else(|| {
            ERROR_RECIPE_NOT_FOUND.create_without_context(TextComponent::text(recipe_str.clone()))
        })?;

        let is_all = recipe_str == "*";
        let candidate_ids: Vec<String> = if is_all {
            collect_all_active_recipe_ids(server)
        } else {
            let normalized = normalize_recipe_id(&recipe_str);
            if !server.recipe_manager.recipe_exists(&normalized) {
                return Err(
                    ERROR_RECIPE_NOT_FOUND.create_without_context(TextComponent::text(recipe_str))
                );
            }
            vec![normalized]
        };

        let all_dynamic = server.recipe_manager.get_dynamic_recipes_internal();
        let mut total_given = 0usize;
        for player in &targets {
            let allowed_ids: Vec<String> = candidate_ids
                .iter()
                .filter(|id| {
                    all_dynamic
                        .iter()
                        .find(|r| {
                            r.recipe_id()
                                .is_some_and(|rid| normalize_recipe_id(rid) == **id)
                        })
                        .is_none_or(|r| {
                            crate::server::recipe::can_player_use_dynamic_recipe(r, server, player)
                        })
                })
                .cloned()
                .collect();
            total_given += player.discover_recipes(server, &allowed_ids) as usize;
        }

        if total_given == 0 {
            return Err(ERROR_GIVE_FAILED.create_without_context());
        }

        let recipe_count_str = total_given.to_string();
        if targets.len() == 1 {
            let msg = TextComponent::translate_cross(
                translation::java::COMMANDS_RECIPE_GIVE_SUCCESS_SINGLE,
                translation::java::COMMANDS_RECIPE_GIVE_SUCCESS_SINGLE,
                [
                    TextComponent::text(recipe_count_str),
                    targets[0].get_display_name(),
                ],
            );
            context.source.send_feedback(msg, true);
        } else {
            let msg = TextComponent::translate_cross(
                translation::java::COMMANDS_RECIPE_GIVE_SUCCESS_MULTIPLE,
                translation::java::COMMANDS_RECIPE_GIVE_SUCCESS_MULTIPLE,
                [
                    TextComponent::text(recipe_count_str),
                    TextComponent::text(targets.len().to_string()),
                ],
            );
            context.source.send_feedback(msg, true);
        }

        Ok(total_given as i32)
    }
}

struct RecipeTakeExecutor {
    all: bool,
}

impl CommandExecutor for RecipeTakeExecutor {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let targets = EntityArgumentType::get_players(context, "targets")?;
        let recipe_str = if self.all {
            "*".to_string()
        } else {
            context.get_argument::<Identifier>("recipe")?.to_string()
        };

        let server = context.source.server.as_ref().ok_or_else(|| {
            ERROR_RECIPE_NOT_FOUND.create_without_context(TextComponent::text(recipe_str.clone()))
        })?;

        let all_recipes = server.recipe_manager.get_dynamic_recipes_internal();
        let is_all = recipe_str == "*";

        let taken_count = if is_all {
            let dynamic_display_count = all_recipes
                .iter()
                .filter(|r| pumpkin_protocol::java::client::play::is_recipe_book_dynamic(r))
                .count();
            let total_display_ids = vanilla_recipe_book_display_count() + dynamic_display_count;
            let all_display_ids: Vec<VarInt> =
                (0..total_display_ids).map(|id| VarInt(id as i32)).collect();
            let packet = CRecipeBookRemove::new(&all_display_ids);

            for player in &targets {
                player
                    .discovered_recipes
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clear();
                player.try_send_client_packet(&packet);
            }
            total_display_ids
        } else {
            let normalized = normalize_recipe_id(&recipe_str);
            let any_discovered = targets
                .iter()
                .any(|player| player.has_discovered_recipe(&normalized));
            if !server.recipe_manager.recipe_exists(&normalized)
                && !pumpkin_data::recipes::is_vanilla_recipe_id(&normalized)
                && !any_discovered
            {
                return Err(
                    ERROR_RECIPE_NOT_FOUND.create_without_context(TextComponent::text(recipe_str))
                );
            }
            let display_ids: Vec<VarInt> =
                resolve_recipe_book_display_ids(&normalized, &all_recipes)
                    .into_iter()
                    .map(VarInt)
                    .collect();
            for player in &targets {
                let removed = player.undiscover_recipe(server, &normalized);
                if !removed && !display_ids.is_empty() {
                    let packet = CRecipeBookRemove::new(&display_ids);
                    player.try_send_client_packet(&packet);
                }
            }
            1
        };

        let taken_count_str = taken_count.to_string();
        if targets.len() == 1 {
            let msg = TextComponent::translate_cross(
                translation::java::COMMANDS_RECIPE_TAKE_SUCCESS_SINGLE,
                translation::java::COMMANDS_RECIPE_TAKE_SUCCESS_SINGLE,
                [
                    TextComponent::text(taken_count_str),
                    targets[0].get_display_name(),
                ],
            );
            context.source.send_feedback(msg, true);
        } else {
            let msg = TextComponent::translate_cross(
                translation::java::COMMANDS_RECIPE_TAKE_SUCCESS_MULTIPLE,
                translation::java::COMMANDS_RECIPE_TAKE_SUCCESS_MULTIPLE,
                [
                    TextComponent::text(taken_count_str),
                    TextComponent::text(targets.len().to_string()),
                ],
            );
            context.source.send_feedback(msg, true);
        }

        Ok((targets.len() * taken_count) as i32)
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
                    .then(literal("*").executes(RecipeGiveExecutor { all: true }))
                    .then(
                        argument(
                            "recipe",
                            RegistryIdArgumentType::resource_key(Identifier::vanilla_static(
                                "recipe",
                            )),
                        )
                        .suggests(RecipeSuggestionProvider)
                        .executes(RecipeGiveExecutor { all: false }),
                    ),
            ),
        )
        .then(
            literal("take").then(
                argument("targets", EntityArgumentType::Players)
                    .then(literal("*").executes(RecipeTakeExecutor { all: true }))
                    .then(
                        argument(
                            "recipe",
                            RegistryIdArgumentType::resource_key(Identifier::vanilla_static(
                                "recipe",
                            )),
                        )
                        .suggests(RecipeSuggestionProvider)
                        .executes(RecipeTakeExecutor { all: false }),
                    ),
            ),
        );

    dispatcher.register(builder);
}
