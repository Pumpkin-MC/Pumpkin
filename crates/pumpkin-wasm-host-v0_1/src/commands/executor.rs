use std::sync::Arc;

use pumpkin_util::text::{
    TextComponent,
    color::{Color, NamedColor},
};

use crate::pumpkin::plugin::command::{
    CommandError as CommandErrorWit, CommandSender, CommandSuggestions, SuggestionRequest,
};
use pumpkin_core::{
    command::{
        context::command_context::CommandContext,
        errors::error_types::DISPATCHER_PARSE_EXCEPTION,
        node::{CommandExecutor, CommandExecutorResult},
        suggestion::{
            provider::SuggestionProvider,
            suggestions::{Suggestions, SuggestionsBuilder},
        },
    },
    server::Server,
};
use pumpkin_wasm_host_common::{
    args::build_consumed_args_from_context, plugin::WasmPlugin, state::PluginHostState,
};
use wasmtime::component::Resource;

fn map_command_result(
    state: &mut PluginHostState,
    result: Result<i32, CommandErrorWit>,
) -> CommandExecutorResult {
    match result {
        Ok(value) => Ok(value),
        Err(CommandErrorWit::InvalidConsumption(value)) => Err(DISPATCHER_PARSE_EXCEPTION
            .create_without_context(TextComponent::text(format!(
                "Invalid consumption: {value:?}"
            )))),
        Err(CommandErrorWit::InvalidRequirement) => Err(DISPATCHER_PARSE_EXCEPTION
            .create_without_context(TextComponent::text("Invalid requirement"))),
        Err(CommandErrorWit::PermissionDenied) => Err(DISPATCHER_PARSE_EXCEPTION
            .create_without_context(TextComponent::text("Permission denied"))),
        Err(CommandErrorWit::CommandFailed(resource)) => Err(DISPATCHER_PARSE_EXCEPTION
            .create_without_context(
                state
                    .take(resource)
                    .expect("todo: make this method return a result"),
            )),
    }
}

pub struct WasmCommandExecutor {
    pub handler_id: u32,
    pub plugin: Arc<WasmPlugin>,
    pub server: Arc<Server>,
}

impl CommandExecutor for WasmCommandExecutor {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let sender = context.source.output.clone();
        let server = self.server.clone();
        let operation = || {
            pumpkin_wasm_host_common::error::command_operation(
                "execution",
                &context.input,
                self.handler_id,
            )
        };
        let stopped =
            self.plugin.store.state().is_terminal() && self.plugin.report_stopped(&operation());
        let consumed_args = build_consumed_args_from_context(context);
        let handler_id = self.handler_id;
        let function = {
            let plugin = self.plugin.instance::<crate::Plugin>();
            plugin.func_handle_command()
        };

        tokio::task::block_in_place(|| {
            tokio::runtime::Handle::current().block_on(async {
                self.plugin
                    .store
                    .call_guest(move |mut guest| {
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

                            let result = guest
                                .call(
                                    function,
                                    (handler_id, sender_resource, server_resource, args_resource),
                                )
                                .await;

                            guest.with(|mut store| {
                                result.map(|(result,)| map_command_result(store.data_mut(), result))
                            })
                        })
                    })
                    .await
                    .map_err(|error| {
                        if !stopped {
                            self.plugin.report_failure(&operation(), &error);
                        }
                        DISPATCHER_PARSE_EXCEPTION.create_without_context(
                            TextComponent::text(format!(
                                "Plugin \"{}\" could not run this command. See the server log.",
                                pumpkin_core::plugin::error::inline(self.plugin.name())
                            ))
                            .color(Color::Named(NamedColor::Red)),
                        )
                    })?
            })
        })
    }
}

pub struct WasmCommandSuggestionProvider {
    pub handler_id: u32,
    pub plugin: Arc<WasmPlugin>,
    pub server: Arc<Server>,
}

impl SuggestionProvider for WasmCommandSuggestionProvider {
    fn suggest(&self, context: &CommandContext, builder: SuggestionsBuilder) -> Suggestions {
        let operation = || {
            pumpkin_wasm_host_common::error::command_operation(
                "completion",
                &context.input,
                self.handler_id,
            )
        };
        if self.plugin.store.state().is_terminal() && self.plugin.report_stopped(&operation()) {
            return Suggestions::empty();
        }
        let sender = context.source.output.clone();
        let server = self.server.clone();
        let input = context.input.clone();
        let request = SuggestionRequest {
            input: input.clone(),
            cursor: input.len().try_into().unwrap_or(u32::MAX),
            start: builder.start.try_into().unwrap_or(u32::MAX),
            remaining: builder.remaining().to_string(),
        };
        let handler_id = self.handler_id;
        let function = {
            let plugin = self.plugin.instance::<crate::Plugin>();
            *plugin.func_handle_command_suggestion().func()
        };

        // The console asks for suggestions from its own thread, outside Tokio
        tokio::task::block_in_place(|| {
            self.server.runtime.block_on(async {
                match self
                    .plugin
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
                            let response = guest
                                .call_func::<(
                                    u32,
                                    Resource<CommandSender>,
                                    Resource<crate::pumpkin::plugin::server::Server>,
                                    SuggestionRequest,
                                ), (CommandSuggestions,)>(
                                    function,
                                    (handler_id, sender_resource, server_resource, request),
                                )
                                .await
                                .map(|(response,)| response);
                            guest.with(|mut store| {
                                response.map(|response| {
                                    let mut builder = builder;
                                    for suggestion in response.values {
                                        if let Some(tooltip) = suggestion.tooltip {
                                            let text = store
                                                .data_mut()
                                                .take(tooltip)
                                                .expect("Invalid text component");
                                            builder = builder
                                                .suggest_with_tooltip(suggestion.value, text);
                                        } else {
                                            builder = builder.suggest(suggestion.value);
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
                        self.plugin.report_failure(&operation(), &error);
                        Suggestions::empty()
                    }
                }
            })
        })
    }
}
