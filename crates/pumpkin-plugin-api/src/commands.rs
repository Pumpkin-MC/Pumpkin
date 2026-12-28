//! Command and suggestion handlers
//!
//! # Building versus running
//!
//! Building a command is synchronous, since `Command::new`, `then` and `execute` are plain host
//! calls. Handlers run asynchronously when the host checks requirements, validates arguments,
//! executes commands or requests suggestions.
//!
//! `execute` and `suggest` store your handler in a table here, get an id and hand only that id to
//! the host, the same way events and tasks work
//!
//! # Registering a subcommand
//!
//! ```rust,ignore
//! let join = CommandNode::literal("join")
//!     .require_permission("arena:join")
//!     .then(CommandNode::choices("team", &["red".into(), "blue".into()])?.execute(Join));
//! let arena = Command::new(&["arena".into(), "a".into()], "Join an arena").then(join);
//! context.try_register_command(arena, "use".into()).await?;
//! ```
//!
//! In the handler, `args.try_get_value("team")` returns `Some(Arg::Simple(team))`.
//! Use `args.context()` for the effective executor and position after `/execute` redirects.
//! The sender still owns the command's feedback. Use `sender.get_locale()` when choosing
//! localized messages and tooltips.
//!
//! `Resource` and `ResourceOrTag` validate entries against available built-in and datapack
//! registries. If the server has no data for a registry, it checks the identifier syntax
//! only. Use `ResourceKey` when the entry need not exist.
//!
//! # Where to look
//!
//! * [`CommandHandler`] runs when the command executes
//! * [`CommandSuggestionHandler`] answers a client's request for completions
//! * [`Command::execute`] and [`CommandNode::execute`] attach a handler

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use crate::{
    Server,
    host::command::{
        Command, CommandContext, CommandError, CommandNode, CommandSender, CommandSuggestion,
        CommandSuggestions, ConsumedArgs, StringType, SuggestionRequest,
    },
    player::CommandFailure,
    registry::{LocalBoxFuture, Registry},
    text::TextComponent,
};

static COMMAND_HANDLERS: Registry<dyn ErasedCommandHandler> = Registry::new();
static COMMAND_SUGGESTION_HANDLERS: Registry<dyn ErasedSuggestionHandler> = Registry::new();

static HAS_COMMANDS: AtomicBool = AtomicBool::new(false);

/// Releases captures after dropped builders, failed registrations or unregistration.
///
/// The SDK collects before attaching new handlers and after load and unload. Call this
/// explicitly after removing a command to release its captures sooner. A dispatch still
/// using an older command tree delays release until a later collection.
pub fn collect_released_handlers() {
    if !HAS_COMMANDS.load(Ordering::Relaxed) {
        return;
    }
    for (id, suggestion) in crate::host::command::take_released_handlers() {
        // Registry::take releases its lock before the capture's destructor can run.
        if suggestion {
            drop(COMMAND_SUGGESTION_HANDLERS.take(id));
        } else {
            drop(COMMAND_HANDLERS.take(id));
        }
    }
}

fn register_handler(handler: impl CommandHandler) -> u32 {
    HAS_COMMANDS.store(true, Ordering::Relaxed);
    collect_released_handlers();
    COMMAND_HANDLERS.register(Arc::new(handler))
}

/// Handles the execution of a registered command
///
/// Attach an implementation with [`Command::execute`] or [`CommandNode::execute`]
///
/// # Examples
///
/// A handler can ask the server a question before it answers, because permission checks are
/// async host imports:
///
/// ```rust,ignore
/// struct Ping;
///
/// impl CommandHandler for Ping {
///     async fn handle(
///         &self,
///         sender: CommandSender,
///         _server: Server,
///         _args: ConsumedArgs,
///     ) -> Result<i32, CommandError> {
///         // has_permission takes only the node now, the host resolves the server itself
///         Ok(i32::from(sender.has_permission("example.ping".to_string()).await))
///     }
/// }
/// ```
#[allow(async_fn_in_trait, reason = "guest futures are intentionally not Send")]
pub trait CommandHandler: Send + Sync + 'static {
    /// Executes the command and returns the result code the server reports
    ///
    /// The sender, server and parsed arguments are owned, so they stay valid across every await
    ///
    /// # Errors
    ///
    /// Return a [`CommandError`] to report a failure to the sender, for example
    /// `CommandError::CommandFailed` with the message to show
    async fn handle(
        &self,
        sender: CommandSender,
        server: Server,
        args: ConsumedArgs,
    ) -> Result<i32, CommandError>;
}

/// A dynamic visibility and execution requirement.
///
/// Input is empty when building the command
/// tree and listing commands, and contains the actual command when parsing. Checks can run during completion
/// and tree serialization, so avoid side effects and use `require_permission` for named permissions.
#[allow(async_fn_in_trait, reason = "guest futures are intentionally not Send")]
pub trait CommandRequirement: Send + Sync + 'static {
    async fn allows(&self, sender: CommandSender, server: Server, context: CommandContext) -> bool;
}

struct RequirementHandler<R>(R);

impl<R: CommandRequirement> CommandHandler for RequirementHandler<R> {
    async fn handle(
        &self,
        sender: CommandSender,
        server: Server,
        args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        Ok(i32::from(
            self.0.allows(sender, server, args.context()).await,
        ))
    }
}

/// Handles server-side suggestions for a command argument
///
/// Attach an implementation with [`CommandNode::suggest`]
#[allow(async_fn_in_trait, reason = "guest futures are intentionally not Send")]
pub trait CommandSuggestionHandler: Send + Sync + 'static {
    /// Computes the suggestions for the current command input
    ///
    /// `start` is a UTF-8 byte offset in the full request input. The span of `length` bytes
    /// must fit between the request's start and cursor, on character boundaries.
    async fn suggest(
        &self,
        sender: CommandSender,
        server: Server,
        request: SuggestionRequest,
    ) -> CommandSuggestions;
}

impl SuggestionRequest {
    /// Replace the current argument, preserving tooltips and the input's UTF-8 byte offsets.
    #[must_use]
    pub fn suggestions(
        &self,
        values: impl IntoIterator<Item = CommandSuggestion>,
    ) -> CommandSuggestions {
        CommandSuggestions {
            start: self.start,
            length: self.cursor.saturating_sub(self.start),
            values: values.into_iter().collect(),
        }
    }
}

impl CommandFailure {
    /// Reconstructs the original message, including translation arguments and styling.
    ///
    /// # Errors
    /// Returns the component parser's error for malformed JSON.
    pub fn message(&self) -> Result<TextComponent, String> {
        TextComponent::from_json(&self.message_json)
    }
}

trait ErasedCommandHandler: Send + Sync {
    fn handle_erased(
        &self,
        sender: CommandSender,
        server: Server,
        args: ConsumedArgs,
    ) -> LocalBoxFuture<'_, Result<i32, CommandError>>;
}

impl<H: CommandHandler> ErasedCommandHandler for H {
    fn handle_erased(
        &self,
        sender: CommandSender,
        server: Server,
        args: ConsumedArgs,
    ) -> LocalBoxFuture<'_, Result<i32, CommandError>> {
        Box::pin(self.handle(sender, server, args))
    }
}

trait ErasedSuggestionHandler: Send + Sync {
    fn suggest_erased(
        &self,
        sender: CommandSender,
        server: Server,
        request: SuggestionRequest,
    ) -> LocalBoxFuture<'_, CommandSuggestions>;
}

impl<H: CommandSuggestionHandler> ErasedSuggestionHandler for H {
    fn suggest_erased(
        &self,
        sender: CommandSender,
        server: Server,
        request: SuggestionRequest,
    ) -> LocalBoxFuture<'_, CommandSuggestions> {
        Box::pin(self.suggest(sender, server, request))
    }
}

// A command id with no handler is a plugin bug, but trapping would take the whole plugin down, so
// the sender gets a failure message instead
pub(crate) async fn dispatch_command(
    command_id: u32,
    sender: CommandSender,
    server: Server,
    args: ConsumedArgs,
) -> Result<i32, CommandError> {
    // The registry lock is released before the handler runs
    let Some(handler) = COMMAND_HANDLERS.get(command_id) else {
        return Err(CommandError::CommandFailed(TextComponent::text(&format!(
            "this command has no handler (id {command_id}), which is a bug in the plugin"
        ))));
    };
    handler.handle_erased(sender, server, args).await
}

// An unknown suggestion id answers with an empty list for the same reason
pub(crate) async fn dispatch_suggestion(
    handler_id: u32,
    sender: CommandSender,
    server: Server,
    request: SuggestionRequest,
) -> CommandSuggestions {
    let Some(handler) = COMMAND_SUGGESTION_HANDLERS.get(handler_id) else {
        return CommandSuggestions {
            start: request.start,
            length: 0,
            values: Vec::new(),
        };
    };
    handler.suggest_erased(sender, server, request).await
}

impl Command {
    /// Attaches an execution handler to this command and returns the command for chaining
    ///
    /// The handler is stored here and the host is given only its id, through
    /// `execute-with-handler-id`
    ///
    /// # Examples
    ///
    /// ```rust,ignore
    /// let ping = Command::new(&["ping".to_string()], "replies when allowed").execute(Ping);
    /// context.register_command(ping, "example.ping".to_string()).await;
    /// ```
    #[must_use]
    pub fn execute<H: CommandHandler>(self, handler: H) -> Self {
        let id = register_handler(handler);
        self.execute_with_handler_id(id)
    }
}

impl CommandNode {
    /// Requires every attached predicate to pass, including named permissions.
    #[must_use]
    pub fn require<R: CommandRequirement>(self, requirement: R) -> Self {
        let id = register_handler(RequirementHandler(requirement));
        self.require_with_handler_id(id)
    }

    /// The validator receives the parsed string under `name`. Return a positive result
    /// to accept it, or a localized `CommandFailed` error to explain a rejection.
    #[must_use]
    pub fn custom<H: CommandHandler>(name: &str, kind: StringType, validator: H) -> Self {
        let id = register_handler(validator);
        Self::custom_with_handler_id(name, kind, id)
    }

    /// Attaches an execution handler to this node and returns the node for chaining
    ///
    /// The handler runs when this node is the last one matched during dispatch, which makes it
    /// the way to give a subcommand or an argument branch its own behaviour
    #[must_use]
    pub fn execute<H: CommandHandler>(self, handler: H) -> Self {
        let id = register_handler(handler);
        self.execute_with_handler_id(id)
    }

    /// Attaches a suggestion handler to this literal or argument.
    ///
    /// Java clients request argument completions via `minecraft:ask_server`.
    /// Java usually completes literals locally, so literal handlers run only when
    /// a request reaches the server. Use an argument for dynamic Java completions.
    #[must_use]
    pub fn suggest<H: CommandSuggestionHandler>(self, handler: H) -> Self {
        HAS_COMMANDS.store(true, Ordering::Relaxed);
        collect_released_handlers();
        let id = COMMAND_SUGGESTION_HANDLERS.register(Arc::new(handler));
        self.suggest_with_handler_id(id)
    }
}
