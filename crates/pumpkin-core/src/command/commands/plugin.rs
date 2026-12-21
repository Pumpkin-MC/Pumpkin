use std::fmt::Write;
use std::path::PathBuf;

use pumpkin_util::PermissionLvl;
use pumpkin_util::permission::{Permission, PermissionDefault, PermissionRegistry};
use pumpkin_util::text::TextComponent;
use pumpkin_util::text::color::NamedColor;
use pumpkin_util::text::hover::HoverEvent;

use crate::command::argument_builder::{ArgumentBuilder, argument, command, literal};
use crate::command::argument_types::core::string::StringArgumentType;
use crate::command::context::command_context::CommandContext;
use crate::command::context::command_source::CommandSource;
use crate::command::node::dispatcher::CommandDispatcher;
use crate::command::node::{CommandExecutor, CommandExecutorResult};
use crate::command::string_reader::StringReader;
use crate::command::suggestion::provider::{SuggestionProvider, SuggestionProviderResult};
use crate::command::suggestion::suggestions::SuggestionsBuilder;
use crate::plugin::{ManagerError, PluginEntry, PluginId, PluginStatus};
use crate::server::Server;

const DESCRIPTION: &str = "Manage server plugins.";
const PERMISSION: &str = "pumpkin:command.plugin";

/// Which plugins a `<plugin>` argument completes to.
enum Suggested {
    /// Everything the manager knows, by name
    Known,
    /// Only what is running, for `unload`
    Active,
    /// Only what is not running, for `load`
    Loadable,
}

struct PluginSuggestions(Suggested);

impl SuggestionProvider for PluginSuggestions {
    fn suggest(
        &self,
        context: &CommandContext,
        builder: SuggestionsBuilder,
    ) -> SuggestionProviderResult {
        let manager = &context.server().plugin_manager;
        let candidates = match self.0 {
            Suggested::Known => manager.plugin_names(),
            Suggested::Active => manager
                .active_plugins()
                .into_iter()
                .map(|metadata| metadata.name)
                .collect(),
            Suggested::Loadable => manager.inactive_names(),
        };

        let opened_quote = builder
            .remaining()
            .chars()
            .next()
            .filter(|&c| StringReader::is_allowed_as_quoted_string_start_end(c));
        builder
            .filter_and_suggest_matching(name_suggestions(candidates, opened_quote))
            .build()
    }
}

/// `(text to match, text to suggest)` for each name.
///
/// The argument is a quotable phrase, so a name that can't be read unquoted comes back quoted,
/// like Brigadier's `StringArgumentType.escapeIfRequired`. Input is matched against the bare
/// name, or against the name quoted with the quote it opened.
fn name_suggestions(
    candidates: Vec<String>,
    opened_quote: Option<char>,
) -> impl Iterator<Item = (String, String)> {
    candidates.into_iter().map(move |candidate| {
        let suggestion = if candidate
            .chars()
            .all(StringReader::is_allowed_in_unquoted_string)
        {
            candidate.clone()
        } else {
            quoted(&candidate, '"')
        };
        let match_text = match opened_quote {
            Some(quote) => quoted(&candidate, quote),
            None => candidate,
        };
        (match_text, suggestion)
    })
}

/// `text` between `quote`, escaped the way `StringReader::read_string_until` reads it back.
fn quoted(text: &str, quote: char) -> String {
    let mut result = String::with_capacity(text.len() + 2);
    result.push(quote);
    for c in text.chars() {
        if c == quote || c == '\\' {
            result.push('\\');
        }
        result.push(c);
    }
    result.push(quote);
    result
}

/// Green while running, yellow while starting, red for everything that is not.
pub(super) const fn status_color(status: &PluginStatus) -> NamedColor {
    match status {
        PluginStatus::Active => NamedColor::Green,
        PluginStatus::Loading => NamedColor::Yellow,
        _ => NamedColor::Red,
    }
}

/// plugin Tooltip -> tells about itself, plus why it is not running.
pub(super) fn hover_text(entry: &PluginEntry) -> String {
    let mut text = entry.metadata.as_ref().map_or_else(
        || format!("File: {}", entry.path.display()),
        |metadata| {
            format!(
                "Version: {}\nAuthors: {}\nDescription: {}\nFile: {}",
                metadata.version,
                metadata.authors.join(", "),
                metadata.description,
                entry.path.display()
            )
        },
    );

    if !entry.status.is_active() {
        let _ = write!(text, "\nStatus: {}", entry.status);
    }

    text
}

/// Sends the outcome of a plugin operation, green on success and red on failure.
fn send_result(source: &CommandSource, result: Result<(), String>, success: String) {
    match result {
        Ok(()) => source.send_feedback(
            TextComponent::text(success).color_named(NamedColor::Green),
            true,
        ),
        Err(message) => source.send_feedback(
            TextComponent::text(message).color_named(NamedColor::Red),
            false,
        ),
    }
}

struct ListExecutor;

impl CommandExecutor for ListExecutor {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let server_arc = context.server().clone();
        let source_clone = context.source.clone();
        let server_clone = server_arc.clone();

        server_arc.spawn_task(async move {
            let entries = server_clone.plugin_manager.plugin_entries().await;
            let active = entries.iter().filter(|e| e.status.is_active()).count();

            let mut message = TextComponent::text(format!("Plugins ({active}/{}):", entries.len()))
                .color_named(NamedColor::Gold)
                .add_child(TextComponent::text("\n"));

            for (i, entry) in entries.iter().enumerate() {
                let name = entry.name();
                let line = entry.metadata.as_ref().map_or_else(
                    || format!("- {name}"),
                    |metadata| {
                        let version = metadata
                            .version
                            .strip_prefix('v')
                            .unwrap_or(&metadata.version);
                        format!("- {name} (v{version})")
                    },
                );

                let mut plugin_component = TextComponent::text(line)
                    .color_named(status_color(&entry.status))
                    .hover_event(HoverEvent::show_text(TextComponent::text(hover_text(
                        entry,
                    ))));

                if let Some(metadata) = &entry.metadata
                    && !metadata.permissions.is_empty()
                {
                    plugin_component = plugin_component.add_child(
                        TextComponent::text(format!(
                            " (Permissions: {})",
                            metadata.permissions.join(", ")
                        ))
                        .color_named(NamedColor::Gray),
                    );
                }
                // After the permissions, so they stay on the plugin's line
                if i < entries.len() - 1 {
                    plugin_component = plugin_component.add_child(TextComponent::text("\n"));
                }

                message = message.add_child(plugin_component);
            }

            source_clone.send_feedback(message, false);
        });

        Ok(1)
    }
}

struct LoadExecutor;

impl CommandExecutor for LoadExecutor {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let argument = StringArgumentType::get(context, "plugin")?.to_string();
        let server_arc = context.server().clone();

        let source_clone = context.source.clone();
        let server_clone = server_arc.clone();
        server_arc.spawn_task(async move {
            // Takes a name like the other subcommands, a path is only needed for a file the
            // manager has never seen
            let entry = server_clone.plugin_manager.plugin_entry(&argument).await;
            let (name, path) = entry.as_ref().map_or_else(
                || (argument.clone(), PathBuf::from(&argument)),
                |entry| (entry.name().into_owned(), entry.path.clone()),
            );

            if entry.as_ref().is_some_and(|entry| entry.status.is_active()) {
                source_clone.send_feedback(
                    TextComponent::text(format!("Plugin {name} is already loaded")),
                    false,
                );
                return;
            }

            // Loader still holds the old copy
            if entry.as_ref().is_some_and(|entry| !entry.can_unload) {
                source_clone.send_feedback(
                    TextComponent::text(format!(
                        "Plugin {name} cannot be loaded again at runtime, restart the server"
                    ))
                    .color_named(NamedColor::Red),
                    false,
                );
                return;
            }

            let loaded = server_clone
                .plugin_manager
                .try_load_plugin(&server_clone, &path)
                .await;
            let result = match loaded {
                // Without metadata the entry is listed by its file name, not the declared one
                Ok(loaded) if loaded.name == name || entry.is_none_or(|e| e.metadata.is_none()) => {
                    Ok(())
                }
                // The file may declare another name now, the requested one is then not loaded
                Ok(loaded) => Err(unload_mismatch(
                    &server_clone,
                    &loaded,
                    format!(
                        "Plugin {name} was not loaded: {} now declares {}",
                        path.display(),
                        loaded.name
                    ),
                )
                .await),
                Err(e) => Err(format!("Failed to load plugin {name}: {e}")),
            };

            send_result(
                &source_clone,
                result,
                format!("Plugin {name} loaded successfully"),
            );
        });

        Ok(1)
    }
}

struct UnloadExecutor;

impl CommandExecutor for UnloadExecutor {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let plugin_name = StringArgumentType::get(context, "plugin")?.to_string();
        let server_arc = context.server().clone();

        if !server_arc.plugin_manager.is_plugin_active(&plugin_name) {
            context.source.send_feedback(
                TextComponent::text(format!("Plugin {plugin_name} is not loaded")),
                false,
            );
            return Ok(1);
        }

        let source_clone = context.source.clone();
        let plugin_name_clone = plugin_name;
        let server_clone = server_arc.clone();
        server_arc.spawn_task(async move {
            let result = match server_clone
                .plugin_manager
                .unload_plugin(&plugin_name_clone)
                .await
            {
                // Unloaded all the same, only its library is kept
                Err(e) if e.is_library_in_use() => {
                    source_clone.send_feedback(
                        TextComponent::text(format!("Plugin {plugin_name_clone} unloaded. {e}"))
                            .color_named(NamedColor::Yellow),
                        true,
                    );
                    return;
                }
                result => {
                    result.map_err(|e| format!("Failed to unload plugin {plugin_name_clone}: {e}"))
                }
            };

            send_result(
                &source_clone,
                result,
                format!("Plugin {plugin_name_clone} unloaded successfully"),
            );
        });

        Ok(1)
    }
}

struct ReloadExecutor;

impl CommandExecutor for ReloadExecutor {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let plugin_name = StringArgumentType::get(context, "plugin")?.to_string();
        let server_arc = context.server().clone();

        let source_clone = context.source.clone();
        let server_clone = server_arc.clone();
        server_arc.spawn_task(async move {
            // The manager has no reload: unload takes a name, load takes the file it came from
            let Some(entry) = server_clone.plugin_manager.plugin_entry(&plugin_name).await else {
                source_clone.send_feedback(
                    TextComponent::text(format!("Plugin {plugin_name} is not known"))
                        .color_named(NamedColor::Red),
                    false,
                );
                return;
            };

            // Loading it a second time would leave two copies registered
            if !entry.can_unload {
                source_clone.send_feedback(
                    TextComponent::text(format!(
                        "Plugin {plugin_name} cannot be unloaded at runtime, restart the server"
                    ))
                    .color_named(NamedColor::Red),
                    false,
                );
                return;
            }

            // A plugin still initializing counts as loaded until it finishes or fails
            if let Err(e) = server_clone
                .plugin_manager
                .wait_for_initialization(&plugin_name)
                .await
            {
                source_clone.send_feedback(
                    TextComponent::text(format!("Failed to reload plugin {plugin_name}: {e}"))
                        .color_named(NamedColor::Red),
                    false,
                );
                return;
            }
            // Checked and unloaded as one load: a replacement that came in since is not unloaded
            let running = server_clone.plugin_manager.active_plugin(&plugin_name);
            let was_loaded = running.is_some();
            // Its unload takes the plugins loaded through it along, they come back after it
            // The file of the copy that is unloaded, not of the entry looked up before the wait
            let (children, path) = match running {
                Some((id, path, can_unload)) => {
                    let unloaded =
                        unload_for_reload(&server_clone, &source_clone, &id, can_unload).await;
                    let Some(children) = unloaded else {
                        return;
                    };
                    (children, path)
                }
                None => (Vec::new(), entry.path.clone()),
            };

            let loaded = server_clone
                .plugin_manager
                .try_load_plugin(&server_clone, &path)
                .await;
            let result = match loaded {
                // Without metadata the entry is listed by its file name, not the declared one
                Ok(loaded) if loaded.name == plugin_name || entry.metadata.is_none() => {
                    let failed = server_clone
                        .plugin_manager
                        .restore_children(&server_clone, children)
                        .await;
                    if !failed.is_empty() {
                        let failed: Vec<String> = failed
                            .iter()
                            .map(|(child, e)| format!("{child} ({e})"))
                            .collect();
                        source_clone.send_feedback(
                            TextComponent::text(format!(
                                "Plugin {plugin_name} reloaded, but plugins loaded through it \
                                 did not come back: {}",
                                failed.join(", ")
                            ))
                            .color_named(NamedColor::Yellow),
                            true,
                        );
                        return;
                    }
                    Ok(())
                }
                // The file may declare another name now, the requested one is then not back
                Ok(loaded) => Err(unload_mismatch(
                    &server_clone,
                    &loaded,
                    format!(
                        "Plugin {plugin_name} was not reloaded: {} now declares {}",
                        path.display(),
                        loaded.name
                    ),
                )
                .await),
                Err(e) if was_loaded => Err(format!(
                    "Plugin {plugin_name} was unloaded but could not be loaded again: {e}"
                )),
                Err(e) => Err(format!("Plugin {plugin_name} could not be loaded: {e}")),
            };

            send_result(
                &source_clone,
                result,
                format!("Plugin {plugin_name} reloaded successfully"),
            );
        });

        Ok(1)
    }
}

/// Unloads the running plugin `id` for a reload. Returns the plugins loaded through it, which
/// its unload took along, or `None` when the reload stops here; the source was told why.
async fn unload_for_reload(
    server: &Server,
    source: &CommandSource,
    id: &PluginId,
    can_unload: bool,
) -> Option<Vec<(String, PathBuf)>> {
    let plugin_name = &id.name;
    // A plugin loaded through it, however deep, that can't unload would stay inactive until
    // restart
    if !can_unload || server.plugin_manager.is_resident(plugin_name).await {
        source.send_feedback(
            TextComponent::text(format!(
                "Plugin {plugin_name} or a plugin loaded through it cannot be unloaded at \
                 runtime, restart the server"
            ))
            .color_named(NamedColor::Red),
            false,
        );
        return None;
    }
    let children = server.plugin_manager.loaded_through(plugin_name).await;
    if let Err(e) = server.plugin_manager.unload_loaded(id).await {
        let in_use = e.is_library_in_use();
        let (message, color) = if matches!(e, ManagerError::PluginNotFound(_)) {
            let message = "was loaded again in the meantime, not reloaded";
            (format!("Plugin {plugin_name} {message}"), NamedColor::Red)
        } else if in_use {
            (
                format!("Plugin {plugin_name} unloaded. {e}"),
                NamedColor::Yellow,
            )
        } else {
            let message = format!("Failed to unload plugin {plugin_name}: {e}");
            (message, NamedColor::Red)
        };
        source.send_feedback(TextComponent::text(message).color_named(color), false);
        // Unloaded all the same, only its library is kept
        if !in_use {
            return None;
        }
    }
    Some(children)
}

/// Unloads a plugin loaded under another name than asked for, returns the error to report.
async fn unload_mismatch(server: &Server, loaded: &PluginId, mismatch: String) -> String {
    match server.plugin_manager.unload_loaded(loaded).await {
        Ok(()) => mismatch,
        Err(e) => format!("{mismatch}, and unloading {} failed: {e}", loaded.name),
    }
}

/// One gray detail line appended to a `/plugin info` message.
fn info_line(message: TextComponent, text: String) -> TextComponent {
    message
        .add_child(TextComponent::text("\n"))
        .add_child(TextComponent::text(text).color_named(NamedColor::Gray))
}

/// Full `/plugin info` message for one entry: name, status, path, and metadata when there is any.
fn info_message(entry: &PluginEntry) -> TextComponent {
    let mut message = TextComponent::text(entry.name().into_owned())
        .color_named(NamedColor::Gold)
        .add_child(TextComponent::text("\n"))
        .add_child(
            TextComponent::text(format!("Status: {}", entry.status))
                .color_named(status_color(&entry.status)),
        );
    message = info_line(message, format!("Path: {}", entry.path.display()));

    let Some(metadata) = &entry.metadata else {
        return message;
    };

    message = info_line(message, format!("Version: {}", metadata.version));
    message = info_line(message, format!("Authors: {}", metadata.authors.join(", ")));
    message = info_line(message, format!("Description: {}", metadata.description));

    if !metadata.dependencies.is_empty() {
        message = info_line(
            message,
            format!("Dependencies: {}", metadata.dependencies.join(", ")),
        );
    }
    if !metadata.permissions.is_empty() {
        message = info_line(
            message,
            format!("Permissions: {}", metadata.permissions.join(", ")),
        );
    }

    message
}

struct InfoExecutor;

impl CommandExecutor for InfoExecutor {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let plugin_name = StringArgumentType::get(context, "plugin")?.to_string();
        let server_arc = context.server().clone();

        let source_clone = context.source.clone();
        let server_clone = server_arc.clone();
        server_arc.spawn_task(async move {
            let Some(entry) = server_clone.plugin_manager.plugin_entry(&plugin_name).await else {
                source_clone.send_feedback(
                    TextComponent::text(format!("Plugin {plugin_name} is not known"))
                        .color_named(NamedColor::Red),
                    false,
                );
                return;
            };

            source_clone.send_feedback(info_message(&entry), false);
        });

        Ok(1)
    }
}

struct ReloadAllExecutor;

impl CommandExecutor for ReloadAllExecutor {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let server_arc = context.server().clone();

        let source_clone = context.source.clone();
        let server_clone = server_arc.clone();
        server_arc.spawn_task(async move {
            if let Err(e) = server_clone
                .plugin_manager
                .reload_all_plugins(&server_clone)
                .await
            {
                source_clone.send_feedback(
                    TextComponent::text(format!("Failed to reload plugins: {e}"))
                        .color_named(NamedColor::Red),
                    false,
                );
                return;
            }

            let entries = server_clone.plugin_manager.plugin_entries().await;
            let active = entries.iter().filter(|e| e.status.is_active()).count();
            let inactive = entries.len() - active;

            // Which ones are not running is what `/plugins` is for
            let (color, note) = if inactive == 0 {
                (NamedColor::Green, String::new())
            } else {
                (NamedColor::Yellow, format!(", {inactive} not running"))
            };

            source_clone.send_feedback(
                TextComponent::text(format!("Reloaded plugins: {active} active{note}"))
                    .color_named(color),
                true,
            );
        });

        Ok(1)
    }
}

struct HotReloadExecutor(bool);

impl CommandExecutor for HotReloadExecutor {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let enabled = self.0;
        let server_arc = context.server().clone();
        let source_clone = context.source.clone();
        let server_clone = server_arc.clone();

        if enabled {
            server_arc.spawn_task(async move {
                if let Err(e) = server_clone.plugin_manager.start_watcher(&server_clone).await {
                    source_clone.send_feedback(
                        TextComponent::text(format!("Failed to start plugin watcher: {e}")),
                        false,
                    );
                    return;
                }

                source_clone.send_feedback(
                    TextComponent::text("Hot reloading has been enabled.")
                        .color_named(NamedColor::Green),
                    true,
                );
                source_clone.send_feedback(
                    TextComponent::text(
                        "WARNING: Hot reloading can impact performance and should only be enabled during plugin development.",
                    )
                    .color_named(NamedColor::Red),
                    false,
                );
            });
        } else {
            server_arc.spawn_task(async move {
                server_clone.plugin_manager.stop_watcher().await;
                source_clone.send_feedback(
                    TextComponent::text("Hot reloading has been disabled.")
                        .color_named(NamedColor::Yellow),
                    true,
                );
            });
        }

        Ok(1)
    }
}

pub fn register(dispatcher: &mut CommandDispatcher, registry: &PermissionRegistry) {
    registry.register_permission_or_panic(Permission::new(
        PERMISSION,
        DESCRIPTION,
        PermissionDefault::Op(PermissionLvl::Three),
    ));

    dispatcher.register(
        command("plugin", DESCRIPTION)
            .requires(PERMISSION)
            .then(literal("list").executes(ListExecutor))
            // Quotable rather than a single word: `load` takes a path, and names can contain spaces
            .then(
                literal("load").then(
                    argument("plugin", StringArgumentType::QuotablePhrase)
                        .suggests(PluginSuggestions(Suggested::Loadable))
                        .executes(LoadExecutor),
                ),
            )
            .then(
                literal("unload").then(
                    argument("plugin", StringArgumentType::QuotablePhrase)
                        .suggests(PluginSuggestions(Suggested::Active))
                        .executes(UnloadExecutor),
                ),
            )
            .then(
                literal("reload").then(
                    argument("plugin", StringArgumentType::QuotablePhrase)
                        .suggests(PluginSuggestions(Suggested::Known))
                        .executes(ReloadExecutor),
                ),
            )
            .then(
                literal("info").then(
                    argument("plugin", StringArgumentType::QuotablePhrase)
                        .suggests(PluginSuggestions(Suggested::Known))
                        .executes(InfoExecutor),
                ),
            )
            .then(literal("reloadall").executes(ReloadAllExecutor))
            .then(
                literal("hotreload")
                    .then(literal("enable").executes(HotReloadExecutor(true)))
                    .then(literal("disable").executes(HotReloadExecutor(false))),
            ),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn suggest(input: &str) -> Vec<String> {
        let names = vec![
            "My Plugin".to_string(),
            "other".to_string(),
            r#"Say "hi""#.to_string(),
        ];
        let opened_quote = input
            .chars()
            .next()
            .filter(|&c| StringReader::is_allowed_as_quoted_string_start_end(c));
        SuggestionsBuilder::new(input, 0)
            .filter_and_suggest_matching(name_suggestions(names, opened_quote))
            .build()
            .suggestions
            .iter()
            .map(pumpkin_command::suggestion::Suggestion::text_as_string)
            .collect()
    }

    #[test]
    fn names_with_spaces_complete_inside_an_opened_quote() {
        assert_eq!(suggest("my"), ["\"My Plugin\""]);
        assert_eq!(suggest("\"my pl"), ["\"My Plugin\""]);
        assert_eq!(suggest("\"oth"), ["other"]);
        assert_eq!(suggest("'my pl"), ["\"My Plugin\""]);
    }

    #[test]
    fn quoted_names_escape_quotes_and_backslashes() {
        assert_eq!(suggest("say"), [r#""Say \"hi\"""#]);
        assert_eq!(suggest(r#""say \"h"#), [r#""Say \"hi\"""#]);
        assert_eq!(quoted(r"a\b'c", '\''), r"'a\\b\'c'");
    }
}
