use std::sync::Arc;

use pumpkin_util::text::{
    TextComponent,
    color::{Color, NamedColor},
};

use crate::ownership::ResourceOwner;
use crate::pumpkin::plugin::command::{CommandError as CommandErrorWit, SuggestionRequest};
use crate::{args::build_consumed_args_from_context, plugin::WasmPlugin, state::PluginHostState};
use pumpkin_core::{
    command::{
        CommandSender,
        context::command_context::CommandContext,
        errors::error_types::DISPATCHER_PARSE_EXCEPTION,
        node::CommandExecutorResult,
        suggestion::suggestions::{Suggestions, SuggestionsBuilder},
    },
    server::Server,
};
use pumpkin_plugin_host::command::{CommandCallbacks, ConsumedArgs};

// Network tasks can dispatch commands before entering the player's region.
// The store captures the current region when it starts the guest call.
pub(crate) async fn run_for_sender<R>(
    server: &Server,
    sender: &CommandSender,
    work: impl Future<Output = wasmtime::Result<R>>,
) -> wasmtime::Result<R> {
    if server.advanced_config.world.region_tick_scheduler
        && let CommandSender::Player(player) = sender
    {
        return ResourceOwner::player(player).run(work).await;
    }
    work.await
}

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

impl CommandCallbacks for WasmPlugin {
    fn execute(
        self: Arc<Self>,
        handler_id: u32,
        server: Arc<Server>,
        context: &CommandContext,
    ) -> CommandExecutorResult {
        let sender = context.source.output.clone();
        let consumed_args = ConsumedArgs(
            build_consumed_args_from_context(context)
                .into_iter()
                .map(|(k, v)| (k, v.into()))
                .collect(),
        );
        let plugin = Arc::clone(&self);
        let runtime = server.runtime.clone();

        tokio::task::block_in_place(|| {
            pumpkin_plugin_runtime::block_on_with_region(&runtime, async {
                let guest_server = Arc::clone(&server);
                run_for_sender(
                    &server,
                    &context.source.output,
                    self.store.call_guest(move |mut guest| {
                        Box::pin(async move {
                            let (sender_resource, server_resource, args_resource) =
                                guest.with(|mut store| {
                                    let sender_resource = store.data_mut().add(sender)?;
                                    let server_resource = match store.data_mut().add(guest_server) {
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
                    }),
                )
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
        let input = context.input.clone();
        let request = SuggestionRequest {
            input: input.clone(),
            cursor: input.len().try_into().unwrap_or(u32::MAX),
            start: builder.start.try_into().unwrap_or(u32::MAX),
            remaining: builder.remaining().to_string(),
        };
        let plugin = Arc::clone(&self);
        let runtime = server.runtime.clone();

        // The console asks for suggestions from its own thread, outside Tokio
        tokio::task::block_in_place(|| {
            pumpkin_plugin_runtime::block_on_with_region(&runtime, async {
                let guest_server = Arc::clone(&server);
                match run_for_sender(
                    &server,
                    &context.source.output,
                    self.store.call_guest(move |mut guest| {
                        Box::pin(async move {
                            let (sender_resource, server_resource) = guest.with(|mut store| {
                                let sender_resource = store.data_mut().add(sender)?;
                                let server_resource = match store.data_mut().add(guest_server) {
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
                    }),
                )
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
