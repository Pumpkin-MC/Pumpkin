use std::sync::Arc;

use pumpkin_util::text::{
    TextComponent,
    color::{Color, NamedColor},
};

use crate::pumpkin::plugin::command::{CommandError as CommandErrorWit, SuggestionRequest};
use crate::{plugin::WasmPlugin, state::PluginHostState};
use pumpkin_core::{
    command::{
        context::{command_context::CommandContext, string_range::StringRange},
        errors::{
            command_syntax_error::CommandSyntaxError,
            error_types::{DISPATCHER_PARSE_EXCEPTION, LiteralCommandErrorType},
        },
        node::CommandExecutorResult,
        suggestion::Suggestion,
        suggestion::suggestions::{Suggestions, SuggestionsBuilder},
    },
    server::Server,
};
use pumpkin_plugin_host::command::{CommandCallbacks, ConsumedArgs};

const INVALID_CONSUMPTION: LiteralCommandErrorType =
    LiteralCommandErrorType::new("plugin.invalid-consumption");

const INVALID_REQUIREMENT: LiteralCommandErrorType =
    LiteralCommandErrorType::new("plugin.invalid-requirement");

const PERMISSION_DENIED: LiteralCommandErrorType =
    LiteralCommandErrorType::new("plugin.permission-denied");

const COMMAND_FAILED: LiteralCommandErrorType =
    LiteralCommandErrorType::new("plugin.command-failed");

fn map_command_result(
    state: &mut PluginHostState,
    result: Result<i32, CommandErrorWit>,
) -> CommandExecutorResult {
    let (kind, message) = match result {
        Ok(value) => return Ok(value),
        Err(CommandErrorWit::InvalidConsumption(name)) => (
            &INVALID_CONSUMPTION,
            TextComponent::text(name.map_or_else(
                || "Invalid command argument".to_owned(),
                |name| format!("Invalid argument: {name}"),
            )),
        ),
        Err(CommandErrorWit::InvalidRequirement) => (
            &INVALID_REQUIREMENT,
            TextComponent::text("Invalid requirement"),
        ),
        Err(CommandErrorWit::PermissionDenied) => {
            (&PERMISSION_DENIED, TextComponent::text("Permission denied"))
        }
        Err(CommandErrorWit::CommandFailed(resource)) => (
            &COMMAND_FAILED,
            state.take(resource).map_err(|_| {
                DISPATCHER_PARSE_EXCEPTION
                    .create_without_context(TextComponent::text("Invalid command error component"))
            })?,
        ),
    };
    Err(CommandSyntaxError::create_without_context(kind, message))
}

impl CommandCallbacks for WasmPlugin {
    fn released_handlers(&self) -> &pumpkin_plugin_host::command::ReleasedHandlers {
        &self.released_handlers
    }

    fn execute(
        self: Arc<Self>,
        handler_id: u32,
        server: Arc<Server>,
        sender: pumpkin_core::command::CommandSender,
        consumed_args: ConsumedArgs,
    ) -> CommandExecutorResult {
        let plugin = Arc::clone(&self);
        let runtime = server.runtime.clone();
        let in_chat = pumpkin_core::net::chat::in_chat_callback();

        tokio::task::block_in_place(|| {
            pumpkin_plugin_runtime::block_on_with_region(&runtime, async {
                self.store
                    .call_guest_with_context(None, in_chat, move |mut guest| {
                        Box::pin(async move {
                            let (sender_resource, server_resource, args_resource) =
                                guest.with(|mut store| {
                                    let sender_resource = store.data_mut().add(sender)?;
                                    let server_resource = match store.data_mut().add(server) {
                                        Ok(resource) => resource,
                                        Err(error) => {
                                            store.data_mut().discard(sender_resource);
                                            return Err(error);
                                        }
                                    };
                                    let args_resource = match store.data_mut().add(consumed_args) {
                                        Ok(resource) => resource,
                                        Err(error) => {
                                            store.data_mut().discard(sender_resource);
                                            store.data_mut().discard(server_resource);
                                            return Err(error);
                                        }
                                    };
                                    Ok::<_, wasmtime::Error>((
                                        sender_resource,
                                        server_resource,
                                        args_resource,
                                    ))
                                })?;

                            let result = plugin
                                .instance::<crate::Plugin>()
                                .call_handle_command(
                                    &mut guest,
                                    handler_id,
                                    sender_resource,
                                    server_resource,
                                    args_resource,
                                )
                                .await;

                            guest.with(|mut store| {
                                result.map(|result| map_command_result(store.data_mut(), result))
                            })
                        })
                    })
                    .await
                    .map_err(|error| {
                        DISPATCHER_PARSE_EXCEPTION.create_without_context(
                            TextComponent::text(format!(
                                "Wasm command failed with following error: {error}"
                            ))
                            .color(Color::Named(NamedColor::Red)),
                        )
                    })?
            })
        })
    }

    fn suggest(
        self: Arc<Self>,
        handler_id: u32,
        server: Arc<Server>,
        context: &CommandContext,
        builder: SuggestionsBuilder,
    ) -> Suggestions {
        let sender = context.source.output.clone();
        let request = SuggestionRequest {
            input: builder.input.clone(),
            cursor: builder.input.len().try_into().unwrap_or(u32::MAX),
            start: builder.start.try_into().unwrap_or(u32::MAX),
            remaining: builder.remaining().to_string(),
        };
        let plugin = Arc::clone(&self);
        let runtime = server.runtime.clone();

        // The console asks for suggestions from its own thread, outside Tokio
        tokio::task::block_in_place(|| {
            pumpkin_plugin_runtime::block_on_with_region(&runtime, async {
                match self
                    .store
                    .call_guest(move |mut guest| {
                        Box::pin(async move {
                            let (sender_resource, server_resource) = guest.with(|mut store| {
                                let sender_resource = store.data_mut().add(sender)?;
                                let server_resource = match store.data_mut().add(server) {
                                    Ok(resource) => resource,
                                    Err(error) => {
                                        store.data_mut().discard(sender_resource);
                                        return Err(error);
                                    }
                                };
                                Ok::<_, wasmtime::Error>((sender_resource, server_resource))
                            })?;
                            let response = plugin
                                .instance::<crate::Plugin>()
                                .call_handle_command_suggestion(
                                    &mut guest,
                                    handler_id,
                                    sender_resource,
                                    server_resource,
                                    request,
                                )
                                .await;
                            guest.with(|mut store| {
                                response.map(|response| {
                                    let mut builder = builder;
                                    let start = response.start as usize;
                                    let end = start.saturating_add(response.length as usize);
                                    let replaced = builder
                                        .input
                                        .get(start..end)
                                        .filter(|_| start >= builder.start);
                                    for suggestion in response.values {
                                        // Consume owned tooltips even when the guest returned an invalid range.
                                        let tooltip = suggestion.tooltip.and_then(|resource| {
                                            store.data_mut().take(resource).ok()
                                        });
                                        if let Some(previous) = replaced
                                            && previous != suggestion.value
                                        {
                                            builder.result.push(Suggestion::new(
                                                StringRange::between(start, end),
                                                suggestion.value,
                                                tooltip,
                                            ));
                                        }
                                    }
                                    builder.build()
                                })
                            })
                        })
                    })
                    .await
                {
                    Ok(suggestions) => suggestions,
                    Err(error) => {
                        tracing::error!("Wasm command suggestion failed: {error}");
                        Suggestions::empty()
                    }
                }
            })
        })
    }
}
