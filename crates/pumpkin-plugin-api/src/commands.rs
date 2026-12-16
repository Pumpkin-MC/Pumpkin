//! Command and suggestion handlers
//!
//! # Building versus running
//!
//! Building a command is synchronous, since `Command::new`, `then` and `execute` are plain host
//! calls, and only the callbacks the host runs later are async: one when the command executes and
//! one when a client asks for suggestions
//!
//! `execute` and `suggest` hand your handler to the server, the same way events and tasks work
//!
//! # Where to look
//!
//! * [`CommandHandler`] runs when the command executes
//! * [`CommandSuggestionHandler`] answers a client's request for completions
//! * [`Command::execute`] and [`CommandNode::execute`] attach a handler

use crate::{
    Server, handlers,
    host::command::{
        Command, CommandError, CommandNode, CommandSender, CommandSuggestions, ConsumedArgs,
        SuggestionRequest,
    },
    registry::LocalBoxFuture,
};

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

/// Handles server-side suggestions for a command argument
///
/// Attach an implementation with [`CommandNode::suggest`]
#[allow(async_fn_in_trait, reason = "guest futures are intentionally not Send")]
pub trait CommandSuggestionHandler: Send + Sync + 'static {
    /// Computes the suggestions for the current command input
    ///
    /// The returned `start` and `length` say which part of the input the suggestions replace, so a
    /// handler can narrow the range when only part of an argument should change
    async fn suggest(
        &self,
        sender: CommandSender,
        server: Server,
        request: SuggestionRequest,
    ) -> CommandSuggestions;
}

pub(crate) trait ErasedCommandHandler: Send + Sync {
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

pub(crate) trait ErasedSuggestionHandler: Send + Sync {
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

impl Command {
    /// Attaches an execution handler to this command and returns the command for chaining
    ///
    /// The server takes the handler and calls it when the command runs
    ///
    /// # Examples
    ///
    /// ```rust,ignore
    /// let ping = Command::new(&["ping".to_string()], "replies when allowed").execute(Ping);
    /// context.register_command(ping, "example.ping".to_string()).await;
    /// ```
    #[must_use]
    pub fn execute<H: CommandHandler>(self, handler: H) -> Self {
        self.execute_with_handler_id(handlers::send_command(Box::new(handler)))
    }
}

impl CommandNode {
    /// Attaches an execution handler to this node and returns the node for chaining
    ///
    /// The handler runs when this node is the last one matched during dispatch, which makes it
    /// the way to give a subcommand or an argument branch its own behaviour
    #[must_use]
    pub fn execute<H: CommandHandler>(self, handler: H) -> Self {
        self.execute_with_handler_id(handlers::send_command(Box::new(handler)))
    }

    /// Attaches a server-side suggestion handler to this argument node and returns the node
    ///
    /// Java clients are told to ask the server for completions with `minecraft:ask_server`, and
    /// the handler runs each time a client does
    #[must_use]
    pub fn suggest<H: CommandSuggestionHandler>(self, handler: H) -> Self {
        self.suggest_with_handler_id(handlers::send_suggestion(Box::new(handler)))
    }
}
