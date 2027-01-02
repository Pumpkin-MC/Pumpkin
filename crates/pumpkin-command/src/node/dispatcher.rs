use crate::argument_builder::{ArgumentBuilder, CommandArgumentBuilder};
use crate::context::command_context::{CommandContext, CommandContextBuilder, ContextChain};
use crate::errors::command_syntax_error::CommandSyntaxError;
use crate::errors::error_types::{
    DISPATCHER_EXPECTED_ARGUMENT_SEPARATOR, DISPATCHER_UNKNOWN_ARGUMENT,
    DISPATCHER_UNKNOWN_COMMAND, LiteralCommandErrorType,
};
use crate::node::Redirection;
use crate::node::attached::{CommandNodeId, NodeId};
use crate::node::detached::CommandDetachedNode;
use crate::node::tree::{NodeIdClassification, ROOT_NODE_ID, Tree};
use crate::source::{CommandSource, DummySource, ReturnValue};
use crate::string_reader::StringReader;
use crate::suggestion::suggestions::{Suggestions, SuggestionsBuilder};
use pumpkin_data::translation::java::COMMAND_CONTEXT_HERE;
use pumpkin_protocol::java::client::play::CommandSuggestion;
use pumpkin_util::text::TextComponent;
use pumpkin_util::text::click::ClickEvent;
use pumpkin_util::text::color::{Color, NamedColor};
use rustc_hash::{FxHashMap, FxHashSet};
use std::collections::BTreeMap;
use std::sync::Arc;

pub const ARG_SEPARATOR: &str = " ";
pub const ARG_SEPARATOR_CHAR: char = ' ';

pub const USAGE_OPTIONAL_OPEN: &str = "[";
pub const USAGE_OPTIONAL_CLOSE: &str = "]";
pub const USAGE_REQUIRED_OPEN: &str = "(";
pub const USAGE_REQUIRED_CLOSE: &str = ")";
pub const USAGE_OR: &str = "|";

/// Thrown when redirection could not be resolved.
/// This shouldn't happen, and only happens when the command is incorrectly configured.
pub const UNRESOLVED_REDIRECT: LiteralCommandErrorType =
    LiteralCommandErrorType::new("Could not resolve redirect to node");

/// Represents the result of parsing.
pub struct ParsingResult<'a, S: CommandSource = DummySource> {
    pub context: CommandContextBuilder<'a, S>,
    pub errors: FxHashMap<NodeId, CommandSyntaxError>,
    pub reader: StringReader<'static>,
}

/// Structs implementing this trait are able to execute upon command completion.
pub trait ResultConsumer<S: CommandSource = DummySource>: Sync + Send {
    /// Reports a finished command.
    ///
    /// # Errors
    ///
    /// A callback can fail the command after it has already run.
    fn on_command_completion(
        &self,
        context: &CommandContext<S>,
        result: ReturnValue,
    ) -> Result<(), CommandSyntaxError>;
}

/// A [`ResultConsumer`] which does nothing.
pub struct EmptyResultConsumer;

impl<S: CommandSource> ResultConsumer<S> for EmptyResultConsumer {
    fn on_command_completion(
        &self,
        _context: &CommandContext<S>,
        _result: ReturnValue,
    ) -> Result<(), CommandSyntaxError> {
        Ok(())
    }
}

/// A [`ResultConsumer`] which defers the given result to the source provided.
pub struct ResultDeferrer;

impl<S: CommandSource> ResultConsumer<S> for ResultDeferrer {
    fn on_command_completion(
        &self,
        context: &CommandContext<S>,
        result: ReturnValue,
    ) -> Result<(), CommandSyntaxError> {
        context.source.call_result(result)
    }
}

/// The core command dispatcher, used to register, parse and execute commands.
///
/// Internally, this dispatcher stores a [`Tree`]. Refer to its documentation
/// for more information about nodes.
#[derive(Clone)]
pub struct CommandDispatcher<S: CommandSource = DummySource> {
    pub tree: Tree<S>,
    pub consumer: Arc<dyn ResultConsumer<S>>,

    /// Primary names of commands that have been turned off through the server
    /// configuration. A disabled command behaves as if it does not exist: it
    /// cannot be executed and is left out of listings and suggestions.
    disabled: FxHashSet<String>,
}

impl<S: CommandSource> Default for CommandDispatcher<S> {
    fn default() -> Self {
        Self::new()
    }
}

impl<S: CommandSource> CommandDispatcher<S> {
    /// Creates a new [`CommandDispatcher`] with a new [`Tree`].
    #[must_use]
    pub fn new() -> Self {
        Self::from_existing_tree(Tree::new())
    }

    /// Creates this [`CommandDispatcher`] from a pre-existing tree.
    #[must_use]
    pub fn from_existing_tree(tree: Tree<S>) -> Self {
        Self {
            tree,
            consumer: Arc::new(ResultDeferrer),
            disabled: FxHashSet::default(),
        }
    }

    fn normalize_command_name(name: &str) -> String {
        name.to_ascii_lowercase()
    }

    /// Turns a command off. A disabled command's primary name is recorded here
    /// so that it can no longer be executed, listed, or suggested, regardless of
    /// which internal dispatcher it lives on.
    pub fn disable_command(&mut self, name: impl Into<String>) {
        let name = name.into();
        self.disabled.insert(Self::normalize_command_name(&name));
    }

    /// Removes a command and all redirects pointing into it.
    pub fn deactivate_plugin_command_and_aliases(&mut self, name: &str) {
        let primary = self.primary_command_name(name);
        self.tree.remove_commands(self.tree.get(&primary));
    }

    pub fn commands_from_source(&self, source: &str) -> impl Iterator<Item = CommandNodeId> {
        self.tree
            .get_root_children()
            .into_iter()
            .filter(move |&id| self.tree[id].meta.source.as_deref() == Some(source))
    }

    /// Removes commands registered by a plugin, including their subcommands and aliases.
    pub fn deactivate_commands_from_source(&mut self, source: &str) {
        let commands = self.commands_from_source(source).collect::<Vec<_>>();
        self.tree.remove_commands(commands);
    }

    #[must_use]
    pub fn is_disabled(&self, name: &str) -> bool {
        if self.disabled.is_empty() {
            return false;
        }
        Self::contains_command_name(&self.disabled, name)
            || Self::contains_command_name(&self.disabled, &self.primary_command_name(name))
    }

    fn contains_command_name(commands: &FxHashSet<String>, name: &str) -> bool {
        let name = Self::normalize_command_name(name);
        if commands.contains(&name) {
            return true;
        }

        let base_name = name.trim_start_matches('/');
        commands.contains(base_name)
            || commands.contains(&format!("/{base_name}"))
            || commands.contains(&format!("//{base_name}"))
    }

    /// Returns `true` if a command (or alias) with the given name is registered
    /// on the node-based tree.
    #[must_use]
    pub fn has_command(&self, name: &str) -> bool {
        self.tree.get(name).is_some()
    }

    /// Collects the names of every root-level alias that redirects to the command
    /// with the given primary name.
    ///
    /// Node-based commands model their aliases as extra root literals that
    /// redirect to the primary node (see `register_with_aliases`). When a command
    /// is disabled we also need to turn those aliases off, otherwise a player
    /// could still reach the live executor through one of them.
    #[must_use]
    pub fn tree_alias_names(&self, primary: &str) -> Vec<String> {
        let primary = Self::normalize_command_name(primary);
        let Some(primary_id) = self.tree.get(&primary) else {
            return Vec::new();
        };
        let primary_node: NodeId = primary_id.into();

        let mut names = Vec::new();
        for child in self.tree.get_root_children() {
            // Index by `NodeId` so we get the `AttachedNode` enum (which exposes
            // `redirect`/`name`) rather than the inner command node.
            let node_id: NodeId = child.into();
            let node = &self.tree[node_id];
            if let Some(redirect) = node.redirect()
                && self.tree.resolve(redirect) == Some(primary_node)
            {
                names.push(node.name().to_ascii_lowercase());
            }
        }
        names
    }

    /// Resolves the primary name of a command from either an alias or a primary name.
    #[must_use]
    pub fn primary_command_name(&self, name: &str) -> String {
        let name = Self::normalize_command_name(name);
        if let Some(node_id) = self.tree.get(&name) {
            let node = &self.tree[NodeId::from(node_id)];
            if let Some(redirect) = node.redirect()
                && let Some(resolved) = self.tree.resolve(redirect)
            {
                return self.tree[resolved].name().to_ascii_lowercase();
            }
            return node.name().to_ascii_lowercase();
        }
        name
    }

    /// Extracts the command name (the first whitespace-separated token) from a
    /// raw input string.
    fn command_name(input: &str) -> &str {
        input.split_whitespace().next().unwrap_or("")
    }

    fn unknown_command_error(reader: &StringReader<'_>) -> CommandSyntaxError {
        DISPATCHER_UNKNOWN_COMMAND.create(
            reader,
            TextComponent::text(Self::command_name(reader.string()).to_owned()),
        )
    }

    /// Registers a command which can then be dispatched.
    /// Returns the local ID of the node attached to the tree.
    pub fn register(&mut self, command_node: impl Into<CommandDetachedNode<S>>) -> CommandNodeId {
        let mut node = command_node.into();
        let name = Self::normalize_command_name(&node.meta.literal);
        node.meta.literal = name.clone().into();
        node.meta.literal_lowercase.clone_from(&name);

        let main_node_id = self.tree.add_child_to_root(node);

        self.register_alternate_slash(&name, main_node_id);
        main_node_id
    }

    fn register_alias(&mut self, name: String, primary: CommandNodeId) {
        let node = &self.tree[primary];
        let mut alias = CommandArgumentBuilder::new(name, node.meta.description.clone())
            .overwrite_requirements(node.owned.requirements.clone());
        if let Some(executor) = &node.owned.command {
            alias = alias.executes_arc(executor.clone());
        }
        self.tree
            .add_child_to_root(alias.redirect(Redirection::Local(primary.into())).build());
    }

    // A slash-prefixed alias must also point directly to the primary command.
    // Chaining redirects loses its children and can bypass a disabled primary.
    fn register_alternate_slash(&mut self, name: &str, primary: CommandNodeId) {
        if let Some(alternate) = Self::alternate_slash_name(name)
            && self.tree.get(&alternate).is_none()
        {
            self.register_alias(alternate, primary);
        }
    }

    #[must_use]
    pub fn alternate_slash_name(name: &str) -> Option<String> {
        let base = name.strip_prefix('/')?;
        Some(
            base.strip_prefix('/')
                .map_or_else(|| format!("//{base}"), |base| format!("/{base}")),
        )
    }

    /// Registers a command and its aliases as root literals.
    pub fn register_with_aliases<Str: AsRef<str>>(
        &mut self,
        command_node: impl Into<CommandDetachedNode<S>>,
        aliases: &[Str],
    ) -> CommandNodeId {
        let primary = self.register(command_node);
        for alias in aliases {
            let name = Self::normalize_command_name(alias.as_ref());
            self.register_alternate_slash(&name, primary);
            self.register_alias(name, primary);
        }
        primary
    }

    /// Executes the given command with the provided source, returning a result of execution.
    ///
    /// # Note
    /// This does not cache parsed input.
    pub fn execute_input(&self, input: &str, source: &S) -> Result<i32, CommandSyntaxError> {
        let mut reader = StringReader::new(input);

        // A disabled command must behave as if it does not exist from every
        // execution path, not just `handle_command`. This backstop covers
        // programmatic callers such as `/execute run <command>`, which reach the
        // dispatcher here without going through `handle_command`.
        if self.is_disabled(Self::command_name(input)) {
            return Err(Self::unknown_command_error(&reader));
        }

        self.execute_reader(&mut reader, source)
    }

    /// Executes the given command in a [`StringReader`] with the provided source, returning a result of execution.
    ///
    /// # Note
    /// This does not cache parsed input.
    pub fn execute_reader(
        &self,
        reader: &mut StringReader<'_>,
        source: &S,
    ) -> Result<i32, CommandSyntaxError> {
        let parsed = self.parse(reader, source);
        self.execute(parsed)
    }

    /// Executes a given result that has already been parsed from an input.
    pub fn execute(&self, parsed: ParsingResult<'_, S>) -> Result<i32, CommandSyntaxError> {
        if parsed.reader.peek().is_some() {
            return Err(Self::unparsed_input_error(&parsed));
        }

        let command = parsed.reader.string();
        let original_context = parsed.context.build(command);

        match ContextChain::try_flatten(&original_context) {
            None => self.fail_unexecutable(&original_context, &parsed.reader),
            Some(flat_context) => {
                flat_context.execute_all(&original_context.source, self.consumer.as_ref())
            }
        }
    }

    // These stay out of line because nested functions recurse through `execute`, and inlined
    // errors would grow every level's stack frame.
    #[cold]
    #[inline(never)]
    fn unparsed_input_error(parsed: &ParsingResult<'_, S>) -> CommandSyntaxError {
        if let Some(err) = parsed.errors.values().next() {
            return err.clone();
        }
        if parsed.context.range.is_empty() {
            Self::unknown_command_error(&parsed.reader)
        } else {
            DISPATCHER_UNKNOWN_ARGUMENT.create(&parsed.reader)
        }
    }

    #[cold]
    #[inline(never)]
    fn fail_unexecutable(
        &self,
        context: &CommandContext<'_, S>,
        reader: &StringReader<'_>,
    ) -> Result<i32, CommandSyntaxError> {
        self.consumer
            .on_command_completion(context, ReturnValue::Failure)?;
        Err(Self::unknown_command_error(reader))
    }

    /// Only parses a given source with the specified source.
    #[must_use]
    pub fn parse_input(&self, command: &str, source: &S) -> ParsingResult<'_, S> {
        let mut reader = StringReader::new(command);
        self.parse(&mut reader, source)
    }

    /// Parses a command owned by a [`StringReader`] with the provided source.
    pub fn parse(&self, reader: &mut StringReader<'_>, source: &S) -> ParsingResult<'_, S> {
        let context = CommandContextBuilder::new(
            self,
            Arc::new(source.clone()),
            ROOT_NODE_ID,
            reader.cursor(),
        );
        self.parse_nodes(ROOT_NODE_ID, reader, &context)
    }

    fn parse_nodes<'a>(
        &'a self,
        node: NodeId,
        original_reader: &mut StringReader<'_>,
        context_so_far: &CommandContextBuilder<'a, S>,
    ) -> ParsingResult<'a, S> {
        let source = context_so_far.source.clone();
        let mut errors: FxHashMap<NodeId, CommandSyntaxError> = FxHashMap::default();
        let mut potentials: Vec<ParsingResult<'a, S>> = Vec::new();
        let cursor = original_reader.cursor();

        for child in self.tree.get_relevant_nodes(original_reader, node) {
            if node == ROOT_NODE_ID
                && !self.disabled.is_empty()
                && self.is_disabled(&self.tree[child].name())
            {
                continue;
            }
            if !self.tree[child]
                .requirements()
                .evaluate_with_input(&source, original_reader.string())
            {
                continue;
            }
            let mut context = context_so_far.clone();
            let mut reader = original_reader.clone();
            let parse_result = {
                if let Err(error) = self.tree.parse(child, &mut reader, &mut context) {
                    Err(error)
                } else {
                    let peek = reader.peek();
                    if peek.is_some() && peek != Some(ARG_SEPARATOR_CHAR) {
                        Err(DISPATCHER_EXPECTED_ARGUMENT_SEPARATOR.create(&reader))
                    } else {
                        Ok(())
                    }
                }
            };
            if let Err(parse_error) = parse_result {
                errors.insert(child, parse_error);
                reader.set_cursor(cursor);
                continue;
            }

            let child_node = &self.tree[child];
            context.with_command(child_node.command().clone());
            let redirect = self.tree[child].redirect();
            if reader.can_read_chars(if redirect.is_some() { 2 } else { 1 }) {
                reader.skip();
                if let Some(redirect) = redirect {
                    let Some(redirect) = self.tree.resolve(redirect) else {
                        errors.insert(child, UNRESOLVED_REDIRECT.create(&reader));
                        reader.set_cursor(cursor);
                        continue;
                    };
                    let child_context =
                        CommandContextBuilder::new(self, source, redirect, reader.cursor());
                    let parsed = self.parse_nodes(redirect, &mut reader, &child_context);
                    context.with_child(parsed.context);
                    return ParsingResult {
                        context,
                        errors: parsed.errors,
                        reader: parsed.reader,
                    };
                }
                let parsed = self.parse_nodes(child, &mut reader, &context);
                potentials.push(parsed);
            } else {
                potentials.push(ParsingResult {
                    context,
                    errors: FxHashMap::default(),
                    reader: reader.clone_into_owned(),
                });
            }
        }

        if potentials.is_empty() {
            ParsingResult {
                context: context_so_far.clone(),
                errors,
                reader: original_reader.clone_into_owned(),
            }
        } else {
            potentials
                .into_iter()
                .min_by(|a, b| {
                    let a_reader_remaining = a.reader.peek().is_some();
                    let b_reader_remaining = b.reader.peek().is_some();

                    let a_has_errors = !a.errors.is_empty();
                    let b_has_errors = !b.errors.is_empty();

                    (a_reader_remaining, a_has_errors).cmp(&(b_reader_remaining, b_has_errors))
                })
                .expect("Potentials list is not empty")
        }
    }

    /// Handle the execution of a command by a given source (sender),
    /// returning appropriate error messages to it if necessary.
    ///
    /// An exact slash-prefixed name takes precedence over a bare command.
    pub fn handle_command(&self, source: &S, input: &str) {
        let _ = self.try_handle_command(source, input);
    }

    /// Dispatches with normal sender feedback and preserves the command's return value.
    pub fn try_handle_command(&self, source: &S, input: &str) -> Result<i32, CommandSyntaxError> {
        let input = self.command_input(input);
        self.execute_input(input, source).inspect_err(|error| {
            Self::send_error_to_source(source, error.clone(), input);
        })
    }

    /// Parses and checks the executable path without invoking executors or redirect modifiers.
    pub fn validate_command(&self, source: &S, input: &str) -> Result<(), CommandSyntaxError> {
        let input = self.command_input(input);
        if self.is_disabled(Self::command_name(input)) {
            return Err(Self::unknown_command_error(&StringReader::new(input)));
        }
        let parsed = self.parse_input(input, source);
        if parsed.reader.peek().is_some() {
            return Err(Self::unparsed_input_error(&parsed));
        }
        let context = parsed.context.build(input);
        ContextChain::try_flatten(&context)
            .map(|_| ())
            .ok_or_else(|| Self::unknown_command_error(&parsed.reader))
    }

    fn command_input<'a>(&self, input: &'a str) -> &'a str {
        let Some(sliced) = input.strip_prefix('/') else {
            return input;
        };
        let name = Self::command_name(input);
        let bare = Self::command_name(sliced);
        if !self.has_command(name)
            && (!name.starts_with("//") || self.has_command(bare))
            && self.tree.allows_slash_fallback(bare)
        {
            return sliced;
        }
        input
    }

    /// Sends a command error to the provided source.
    /// This also shows the contextual information
    /// leading up to the error if necessary.
    #[expect(deprecated)]
    pub fn send_error_to_source(
        source: &impl CommandSource,
        error: CommandSyntaxError,
        command: &str,
    ) {
        source.send_message(error.message.color(Color::Named(NamedColor::Red)));

        if let Some(context) = error.context {
            let i = context.input.floor_char_boundary(context.cursor);

            let mut error_text = TextComponent::empty()
                .color(Color::Named(NamedColor::Gray))
                .click_event(ClickEvent::SuggestCommand {
                    command: format!("/{command}").into(),
                });

            if i > 10 {
                error_text = error_text.add_text("...");
            }

            let start = context.input.ceil_char_boundary(i.saturating_sub(10));

            let command_snippet = &context.input[start..i];
            error_text = error_text.add_text(command_snippet.to_owned());

            if i < context.input.len() {
                let errored_part = &context.input[i..];
                error_text = error_text.add_child(
                    TextComponent::text(errored_part.to_owned())
                        .color(Color::Named(NamedColor::Red))
                        .underlined(),
                );
            }

            error_text = error_text.add_child(
                TextComponent::translate_cross(COMMAND_CONTEXT_HERE, COMMAND_CONTEXT_HERE, &[])
                    .color(Color::Named(NamedColor::Red))
                    .italic(),
            );

            source.send_error(error_text);
        }
    }

    /// Returns a new [`Suggestions`] structure
    /// from the given parsing result, which was a command that was parsed,
    /// assuming the cursor is at the end.
    ///
    /// This is useful to tell the client on what suggestions are there next.
    #[must_use]
    pub fn get_completion_suggestions_at_end(
        &self,
        parsing_result: ParsingResult<'_, S>,
    ) -> Suggestions {
        let length = parsing_result.reader.total_length();
        self.get_completion_suggestions(parsing_result, length)
    }

    /// Returns a new [`Suggestions`] structure
    /// from the given parsing result, which was a command that was parsed.
    ///
    /// This is useful to tell the client on what suggestions are there next.
    #[must_use]
    pub fn get_completion_suggestions(
        &self,
        parsing_result: ParsingResult<'_, S>,
        cursor: usize,
    ) -> Suggestions {
        let full_input = parsing_result.reader.string();
        let cursor = full_input.floor_char_boundary(cursor);
        let context = parsing_result.context;
        let (parent, start) = {
            let node_before_cursor = context.find_suggestion_context(cursor);
            (
                node_before_cursor.parent,
                node_before_cursor.starting_position.min(cursor),
            )
        };

        let truncated_input = &full_input[..cursor];

        // Alias nodes only redirect to their target and have no children of their own,
        // so when the cursor sits right after an alias (e.g. `/alias `), suggest the
        // children of the node it redirects to.
        let suggestion_parent = self.tree[parent]
            .redirect()
            .and_then(|redirect| self.tree.resolve(redirect))
            .unwrap_or(parent);
        if !self.tree[suggestion_parent]
            .requirements()
            .evaluate_with_input(&context.source, truncated_input)
        {
            return Suggestions::empty();
        }
        let children = self.tree.get_children(suggestion_parent);
        let context = context.build(truncated_input);
        let mut suggestions = Vec::with_capacity(children.len());

        for child in children {
            if !self.tree[child]
                .requirements()
                .evaluate_with_input(&context.source, truncated_input)
            {
                continue;
            }
            let builder = SuggestionsBuilder::new(truncated_input, start);

            match self.tree.classify_id(child) {
                NodeIdClassification::Root => {}
                NodeIdClassification::Literal(literal_node_id) => {
                    let node = &self.tree[literal_node_id];
                    if let Some(provider) = &node.meta.suggestion_provider {
                        suggestions.push(provider.suggest(&context, builder));
                    } else if node
                        .meta
                        .literal_lowercase
                        .starts_with(builder.remaining_lowercase())
                    {
                        suggestions.push(builder.suggest(&*node.meta.literal).build());
                    }
                }
                NodeIdClassification::Command(command_node_id) => {
                    let node = &self.tree[command_node_id];
                    if self.is_disabled(&node.meta.literal_lowercase) {
                        continue;
                    }
                    if node
                        .meta
                        .literal_lowercase
                        .starts_with(builder.remaining_lowercase())
                    {
                        suggestions.push(builder.suggest(&*node.meta.literal).build());
                    }
                }
                NodeIdClassification::Argument(argument_node_id) => {
                    let node = &self.tree[argument_node_id];
                    if let Some(provider) = &node.meta.suggestion_provider {
                        suggestions.push(provider.suggest(&context, builder));
                    } else {
                        suggestions
                            .push(node.meta.argument_type.list_suggestions(&context, builder));
                    }
                }
            }
        }

        Suggestions::merge(full_input, suggestions)
    }

    /// Gets all the suggestions as a [`Vec`] of [`CommandSuggestion`].
    ///
    /// # Panics
    ///
    /// This function currently panics if the source provided was a dummy source.
    /// This is subject to change in the future.
    #[must_use]
    pub fn suggest(&self, input: &str, source: &S) -> Vec<CommandSuggestion> {
        self.suggest_with_range(input, source)
            .suggestions
            .into_iter()
            .map(|suggestion| CommandSuggestion {
                suggestion: suggestion.text.cached_text().clone(),
                tooltip: suggestion.tooltip,
            })
            .collect()
    }

    #[must_use]
    pub fn suggest_with_range(&self, input: &str, source: &S) -> Suggestions {
        // Never suggest arguments for a command that has been turned off.
        if self.is_disabled(Self::command_name(input)) {
            return Suggestions::empty();
        }

        let parsed = self.parse_input(input, source);
        self.get_completion_suggestions_at_end(parsed)
    }

    /// Gets all the commands usable in this dispatcher, sorted.
    /// The map returned has the key as the command name
    /// and the value as the command's description.
    #[must_use]
    pub fn get_all_commands(&self) -> BTreeMap<&str, &str> {
        let mut commands: BTreeMap<&str, &str> = BTreeMap::new();

        for command in self.tree.get_root_children() {
            let meta = &self.tree[command].meta;
            if self.is_disabled(&meta.literal_lowercase) {
                continue;
            }
            commands.insert(&meta.literal_lowercase, &meta.description);
        }

        commands
    }

    /// Gets all the commands usable in this dispatcher, which
    /// the given source is able to use.
    /// The map returned has the key as the command name
    /// and the value as the command's description.
    #[must_use]
    pub fn get_all_permitted_commands(&self, source: &S) -> BTreeMap<&str, &str> {
        let mut commands: BTreeMap<&str, &str> = BTreeMap::new();

        for command in self.tree.get_root_children() {
            if self.tree.can_use(command.into(), source) {
                let meta = &self.tree[command].meta;
                if self.is_disabled(&meta.literal_lowercase) {
                    continue;
                }
                commands.insert(&meta.literal_lowercase, &meta.description);
            }
        }

        commands
    }

    /// Gets the description and usage of each permitted command of the given source.
    ///
    /// The key is the command identifier,
    /// and the value is a tuple of `(description, usage)`.
    #[must_use]
    pub fn get_all_permitted_commands_usage(&self, source: &S) -> BTreeMap<&str, (&str, Box<str>)> {
        let mut commands: BTreeMap<&str, (&str, Box<str>)> = BTreeMap::new();

        for (command_node_id, usage) in self.get_usage_of_commands(source) {
            let meta = &self.tree[command_node_id].meta;
            let command_name = meta.literal.as_ref();
            if self.is_disabled(&meta.literal_lowercase) {
                continue;
            }
            let command_description = meta.description.as_ref();
            commands.insert(command_name, (command_description, usage.into_boxed_str()));
        }

        commands
    }

    /// Collect aliases separately so they never rerun a command's child predicates.
    pub fn get_permitted_command_summaries(
        &self,
        source: &S,
    ) -> impl Iterator<Item = (&super::CommandNodeMetadata, String, Vec<String>)> {
        let mut commands = BTreeMap::new();
        let mut aliases = FxHashMap::<_, Vec<String>>::default();
        for id in self.tree.get_root_children() {
            let meta = &self.tree[id].meta;
            if self.is_disabled(&meta.literal_lowercase) {
                continue;
            }
            let node = &self.tree[NodeId::from(id)];
            if let Some(target) = node.redirect().and_then(|r| self.tree.resolve(r))
                && self.tree.is_command_node(target)
            {
                if self.tree.can_use(id.into(), source) {
                    aliases
                        .entry(target)
                        .or_default()
                        .push(meta.literal.to_string());
                }
            } else if let Some(usage) = self.get_usage_of_command(id, source) {
                commands.insert(&meta.literal, (id, meta, usage));
            }
        }
        commands.into_values().map(move |(id, meta, usage)| {
            let mut names = aliases.remove(&NodeId::from(id)).unwrap_or_default();
            names.sort_unstable();
            (meta, usage, names)
        })
    }

    /// Gets the description and usage of commands from a specific plugin.
    /// Only returns commands that the source has permission to use.
    #[must_use]
    pub fn get_all_permitted_commands_usage_by_plugin(
        &self,
        source: &S,
        plugin_name: &str,
    ) -> BTreeMap<&str, (&str, Box<str>)> {
        let mut commands: BTreeMap<&str, (&str, Box<str>)> = BTreeMap::new();

        for (command_node_id, usage) in self.get_usage_of_commands(source) {
            let meta = &self.tree[command_node_id].meta;
            if self.is_disabled(&meta.literal_lowercase) {
                continue;
            }
            if let Some(src) = &meta.source
                && src == plugin_name
            {
                let command_name = meta.literal.as_ref();
                let command_description = meta.description.as_ref();
                commands.insert(command_name, (command_description, usage.into_boxed_str()));
            }
        }

        commands
    }

    /// Gets the description and usage of a given command of the given source.
    /// Returns `None` if not found or the source has insufficient permissions.
    ///
    /// The key is the command identifier,
    /// and the value is a tuple of `(description, usage)`.
    #[must_use]
    pub fn get_permitted_command_usage(
        &self,
        source: &S,
        command: &str,
    ) -> Option<(&str, Box<str>)> {
        if self.is_disabled(command) {
            return None;
        }
        let command_node_id = self.tree.get(command)?;

        // This propagates `None` to the function result if permissions are insufficient.
        let usage = self.get_usage_of_command(command_node_id, source)?;

        let description = self.tree[command_node_id].meta.description.as_ref();

        Some((description, usage.into_boxed_str()))
    }

    /// Returns the usage of the given command node.
    #[must_use]
    pub fn get_usage_of_command(&self, command_node: CommandNodeId, source: &S) -> Option<String> {
        // We know the root DOES NOT have an executor, so we pass false to `is_optional`.
        self.get_usage_recursive(command_node.into(), source, false, false, None)
            .map(|mut usage| {
                // We add a slash as the prefix.
                usage.insert(0, '/');
                usage
            })
    }

    /// Returns the usage of each child of the given node (permitted for the given source).
    #[must_use]
    pub fn get_usage_of_children(&self, node: NodeId, source: &S) -> FxHashMap<NodeId, String> {
        let mut map = FxHashMap::default();

        let is_optional = self.tree[node].command().is_some();
        for child in self.tree.get_children(node) {
            if let Some(usage) = self.get_usage_recursive(child, source, is_optional, false, None) {
                map.insert(child, usage);
            }
        }

        map
    }

    /// Returns the usage of each command (permitted for the given source).
    #[must_use]
    pub fn get_usage_of_commands(&self, source: &S) -> FxHashMap<CommandNodeId, String> {
        self.get_usage_of_children(ROOT_NODE_ID, source)
            .into_iter()
            // This is safe because every child of the root child is a command node.
            .map(|(k, mut v)| {
                // We add a slash at the beginning for command usage.
                v.insert(0, '/');
                (CommandNodeId(k.0), v)
            })
            .collect()
    }

    /// Internal function to recurse usages.
    fn get_usage_recursive(
        &self,
        node: NodeId,
        source: &S,
        is_optional: bool,
        deep: bool,
        redirector_usage_text: Option<String>,
    ) -> Option<String> {
        if !self.tree.can_use(node, source) {
            return None;
        }

        let usage_text = redirector_usage_text.unwrap_or_else(|| {
            let mut text = self.tree[node].usage_text();
            if is_optional {
                text = format!("{USAGE_OPTIONAL_OPEN}{text}{USAGE_OPTIONAL_CLOSE}");
            }
            text
        });
        let child_optional = self.tree[node].command().is_some();

        if !deep {
            if let Some(redirect) = self.tree[node].redirect() {
                if let Some(target) = self.tree.resolve(redirect) {
                    let target_usage = if target == node {
                        "...".to_string()
                    } else if self.tree.is_command_node(node) && self.tree.is_command_node(target) {
                        // Show the target's usage under the alias name, not as a redirect.
                        return self.get_usage_recursive(
                            target,
                            source,
                            is_optional,
                            deep,
                            Some(usage_text),
                        );
                    } else {
                        format!("-> {}", self.tree[target].usage_text())
                    };
                    return Some(format!("{usage_text}{ARG_SEPARATOR}{target_usage}"));
                }
            } else {
                let mut child_usages = Vec::new();
                for child in self.tree.get_children(node) {
                    if let Some(usage) =
                        self.get_usage_recursive(child, source, child_optional, true, None)
                        && !child_usages.contains(&usage)
                    {
                        child_usages.push(usage);
                    }
                }
                if let [child_usage] = child_usages.as_slice() {
                    return Some(format!("{usage_text}{ARG_SEPARATOR}{child_usage}"));
                }
                if !child_usages.is_empty() {
                    let (open, close) = if child_optional {
                        (USAGE_OPTIONAL_OPEN, USAGE_OPTIONAL_CLOSE)
                    } else {
                        (USAGE_REQUIRED_OPEN, USAGE_REQUIRED_CLOSE)
                    };

                    let mut result_usage = usage_text;
                    result_usage += ARG_SEPARATOR;
                    result_usage += open;
                    let mut first = true;
                    for child_usage in child_usages {
                        if !first {
                            result_usage += USAGE_OR;
                        }
                        result_usage += &*child_usage;
                        first = false;
                    }
                    result_usage += close;
                    return Some(result_usage);
                }
            }
        }

        Some(usage_text)
    }
}

#[cfg(test)]
mod test {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    use pumpkin_util::text::TextComponent;

    use crate::argument_builder::{
        ArgumentBuilder, CommandArgumentBuilder, LiteralArgumentBuilder, RequiredArgumentBuilder,
        command, literal,
    };
    use crate::argument_types::core::integer::IntegerArgumentType;
    use crate::context::command_context::CommandContext;
    use crate::errors::error_types::DISPATCHER_UNKNOWN_COMMAND;
    use crate::node::dispatcher::CommandDispatcher;
    use crate::node::{CommandExecutor, CommandExecutorResult};
    use crate::source::{CommandSource, DummySource};
    use crate::suggestion::{
        provider::SuggestionProvider,
        suggestions::{Suggestions, SuggestionsBuilder},
    };

    #[test]
    fn unknown_command() {
        let mut dispatcher = CommandDispatcher::new();
        dispatcher.register(
            CommandArgumentBuilder::new("unknown", "A command without an executor").build(),
        );
        let source = DummySource::dummy();
        let result = dispatcher.execute_input("unknown", &source);
        assert!(result.is_err_and(|error| error.error_type == &DISPATCHER_UNKNOWN_COMMAND));
    }

    #[test]
    fn unknown_command_message_includes_command_name() {
        use pumpkin_util::translation::Locale;

        for (input, registered, disabled) in [
            ("x", false, false),
            ("x extra arguments", false, false),
            ("x", true, false),
            ("x extra arguments", true, true),
        ] {
            let mut dispatcher = CommandDispatcher::new();
            if registered {
                dispatcher.register(CommandArgumentBuilder::new("x", "test command").build());
            }
            if disabled {
                dispatcher.disable_command("x");
            }
            let error = dispatcher
                .execute_input(input, &DummySource::dummy())
                .expect_err("unknown or unavailable command");
            let expected = "Unknown command: x. Please check that the command exists and that you have permission to use it.";
            assert_eq!(
                error.message.clone().to_pretty_console(),
                "Unknown or incomplete command. See below for error"
            );
            assert_eq!(error.message.0.to_bedrock_legacy(Locale::EnUs), expected);
            let java = serde_json::to_value(&error.message).expect("Java text component");
            assert_eq!(java["translate"], "command.unknown.command");
            assert_eq!(java["with"][0]["text"], "x");
            assert_eq!(error.context.expect("error context").input, input);
        }
    }

    #[test]
    fn simple_command() {
        let mut dispatcher = CommandDispatcher::new();
        let executor: fn(&CommandContext) -> CommandExecutorResult = |_| Ok(1);
        dispatcher
            .register(CommandArgumentBuilder::new("simple", "A simple command").executes(executor));
        let source = DummySource::dummy();
        let result = dispatcher.execute_input("simple", &source);
        assert_eq!(result, Ok(1));
    }

    #[test]
    fn disabled_command_cannot_be_executed_directly() {
        // Guards the `/execute run <command>` bypass: a disabled command must be
        // rejected even when reached through `execute_input` rather than
        // `handle_command`.
        let mut dispatcher = CommandDispatcher::new();
        let executor: fn(&CommandContext) -> CommandExecutorResult = |_| Ok(1);
        dispatcher
            .register(CommandArgumentBuilder::new("simple", "A simple command").executes(executor));
        dispatcher.disable_command("simple");

        let source = DummySource::dummy();
        let result = dispatcher.execute_input("simple", &source);
        assert!(result.is_err_and(|error| error.error_type == &DISPATCHER_UNKNOWN_COMMAND));
    }

    #[test]
    fn plugin_commands_follow_unload_and_reload_lifecycle() {
        let mut dispatcher = CommandDispatcher::new();
        let executor: fn(&CommandContext) -> CommandExecutorResult = |_| Ok(1);
        let command = || {
            CommandArgumentBuilder::new("Plugin-Command", "A plugin command")
                .with_source("test-plugin")
                .executes(executor)
        };

        dispatcher.register_with_aliases(command(), &["Plugin-Alias"]);
        let source = DummySource::dummy();
        assert_eq!(dispatcher.execute_input("plugin-command", &source), Ok(1));
        assert_eq!(dispatcher.execute_input("plugin-alias", &source), Ok(1));

        dispatcher.deactivate_commands_from_source("test-plugin");
        assert!(!dispatcher.has_command("plugin-alias"));
        assert!(!dispatcher.has_command("plugin-command"));
        assert!(
            dispatcher
                .execute_input("plugin-command", &source)
                .is_err_and(|error| error.error_type == &DISPATCHER_UNKNOWN_COMMAND)
        );
        assert!(
            dispatcher
                .execute_input("plugin-alias", &source)
                .is_err_and(|error| error.error_type == &DISPATCHER_UNKNOWN_COMMAND)
        );

        dispatcher.register_with_aliases(command(), &["Plugin-Alias"]);
        assert_eq!(dispatcher.execute_input("plugin-command", &source), Ok(1));
        assert_eq!(dispatcher.execute_input("plugin-alias", &source), Ok(1));
        assert_eq!(
            dispatcher.tree_alias_names("PLUGIN-COMMAND"),
            vec!["plugin-alias"]
        );

        dispatcher.deactivate_plugin_command_and_aliases("PLUGIN-ALIAS");
        assert!(
            dispatcher
                .execute_input("plugin-command", &source)
                .is_err_and(|error| error.error_type == &DISPATCHER_UNKNOWN_COMMAND)
        );
        assert!(
            dispatcher
                .execute_input("plugin-alias", &source)
                .is_err_and(|error| error.error_type == &DISPATCHER_UNKNOWN_COMMAND)
        );

        dispatcher.register_with_aliases(command(), &["Plugin-Alias"]);
        dispatcher.disable_command("PLUGIN-COMMAND");
        dispatcher.deactivate_commands_from_source("test-plugin");
        dispatcher.register_with_aliases(command(), &["Plugin-Alias"]);
        assert!(
            dispatcher
                .execute_input("plugin-command", &source)
                .is_err_and(|error| error.error_type == &DISPATCHER_UNKNOWN_COMMAND)
        );
    }

    #[test]
    fn unloading_a_plugin_preserves_later_redirects_and_drops_old_children() {
        let mut dispatcher = CommandDispatcher::new();
        let executor: fn(&CommandContext) -> CommandExecutorResult = |_| Ok(0);
        dispatcher.register_with_aliases(
            command("old", "")
                .with_source("plugin")
                .then(literal("child").executes(executor)),
            &["alias"],
        );
        dispatcher.register_with_aliases(
            command("keep", "").then(literal("child").executes(executor)),
            &["redirect", "/other"],
        );
        dispatcher.deactivate_commands_from_source("plugin");
        dispatcher.register(command("old", "").with_source("plugin").executes(executor));
        let source = DummySource::dummy();
        assert!(dispatcher.validate_command(&source, "old child").is_err());
        assert!(dispatcher.validate_command(&source, "alias child").is_err());
        assert_eq!(
            dispatcher.try_handle_command(&source, "/redirect child"),
            Ok(0)
        );
        assert_eq!(dispatcher.execute_input("//other child", &source), Ok(0));
        dispatcher.disable_command("keep");
        assert!(dispatcher.execute_input("//other child", &source).is_err());
    }

    #[test]
    fn arithmetic_command() {
        enum Operation {
            Add,
            Subtract,
            Multiply,
            Divide,
        }

        struct Executor(Operation);
        impl CommandExecutor for Executor {
            fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
                let operand1: i32 = *context.get_argument("operand1")?;
                let operand2: i32 = *context.get_argument("operand2")?;
                Ok(match self.0 {
                    Operation::Add => operand1 + operand2,
                    Operation::Subtract => operand1 - operand2,
                    Operation::Multiply => operand1 * operand2,
                    Operation::Divide => operand1 / operand2,
                })
            }
        }

        let mut dispatcher = CommandDispatcher::new();
        dispatcher.register(
            CommandArgumentBuilder::new(
                "arithmetic",
                "A command which adds two integers, returning the result",
            )
            .then(
                RequiredArgumentBuilder::new("operand1", IntegerArgumentType::any())
                    .then(
                        LiteralArgumentBuilder::new("+").then(
                            RequiredArgumentBuilder::new("operand2", IntegerArgumentType::any())
                                .executes(Executor(Operation::Add)),
                        ),
                    )
                    .then(
                        LiteralArgumentBuilder::new("-").then(
                            RequiredArgumentBuilder::new("operand2", IntegerArgumentType::any())
                                .executes(Executor(Operation::Subtract)),
                        ),
                    )
                    .then(
                        LiteralArgumentBuilder::new("*").then(
                            RequiredArgumentBuilder::new("operand2", IntegerArgumentType::any())
                                .executes(Executor(Operation::Multiply)),
                        ),
                    )
                    .then(
                        LiteralArgumentBuilder::new("/").then(
                            RequiredArgumentBuilder::new("operand2", IntegerArgumentType::any())
                                .executes(Executor(Operation::Divide)),
                        ),
                    ),
            ),
        );
        let source = DummySource::dummy();
        assert_eq!(
            dispatcher.execute_input("arithmetic 3 + -7", &source),
            Ok(-4)
        );
        assert_eq!(
            dispatcher.execute_input("arithmetic 4 - -8", &source),
            Ok(12)
        );
        assert_eq!(
            dispatcher.execute_input("arithmetic 2 * 9", &source),
            Ok(18)
        );
        assert_eq!(dispatcher.execute_input("arithmetic 9 / 2", &source), Ok(4));
    }

    #[test]
    fn alias_simple() {
        let mut dispatcher = CommandDispatcher::new();
        let executor: fn(&CommandContext) -> CommandExecutorResult = |_| Ok(1);
        dispatcher.register(CommandArgumentBuilder::new("a", "A command").executes(executor));
        // Note that we CANNOT use redirect here as node itself needs to execute the command,
        // not its 'children'.
        dispatcher.register(CommandArgumentBuilder::new("b", "An alias for /a").executes(executor));
        let source = DummySource::dummy();
        assert_eq!(dispatcher.execute_input("a", &source), Ok(1));
        assert_eq!(dispatcher.execute_input("b", &source), Ok(1));
    }

    #[test]
    fn alias_complex() {
        struct Executor;
        impl CommandExecutor for Executor {
            fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
                Ok(*context.get_argument("result")?)
            }
        }

        let mut dispatcher = CommandDispatcher::new();

        let a = dispatcher.register(CommandArgumentBuilder::new("a", "A command").then(
            RequiredArgumentBuilder::new("result", IntegerArgumentType::any()).executes(Executor),
        ));
        // Note that this time, we SHOULD use redirect - it is leading to another node having `command`.
        dispatcher.register(CommandArgumentBuilder::new("b", "An alias for /a").redirect(a));
        let source = DummySource::dummy();
        assert_eq!(dispatcher.execute_input("a 5", &source), Ok(5));
        assert_eq!(dispatcher.execute_input("b 7", &source), Ok(7));
    }

    #[test]
    fn completion_offsets_follow_original_utf8_input() {
        // U+0130 expands to three bytes when lowercased.
        let input = "echo İİ É";
        let start = "echo İİ ".len();
        let builder = SuggestionsBuilder::new(input, start);
        assert_eq!(builder.remaining_lowercase(), "é");
        assert_eq!(
            builder.create_offset("echo ".len()).remaining_lowercase(),
            "i\u{307}i\u{307} é"
        );
        assert_eq!(builder.suggest("éclair").build().range.start, start);
    }

    #[test]
    fn aliases_share_usage_and_preserve_literal_suggestions() -> Result<(), &'static str> {
        struct Provider;

        impl SuggestionProvider for Provider {
            fn suggest(&self, _: &CommandContext, builder: SuggestionsBuilder) -> Suggestions {
                builder.suggest("join").build()
            }
        }

        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let mut dispatcher = CommandDispatcher::new();
        let executor: fn(&CommandContext) -> CommandExecutorResult = |_| Ok(1);
        dispatcher.register_with_aliases(
            command("arena", "Arena").then(
                literal("join")
                    .requires(crate::node::Requirement::with_input(move |_, input| {
                        if input.is_empty() {
                            counter.fetch_add(1, Ordering::Relaxed);
                        }
                        !input.starts_with("blocked ")
                    }))
                    .suggests(Provider)
                    .executes(executor),
            ),
            &["queue", "blocked"],
        );
        let source = DummySource::dummy();
        let (_, usage, aliases) = dispatcher
            .get_permitted_command_summaries(&source)
            .next()
            .ok_or("missing arena command")?;
        assert_eq!(usage, "/arena join");
        assert_eq!(aliases, ["blocked", "queue"]);
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        assert!(dispatcher.suggest("blocked ", &source).is_empty());
        assert!(dispatcher.execute_input("blocked join", &source).is_err());
        assert_eq!(dispatcher.suggest("queue ", &source)[0].suggestion, "join");
        Ok(())
    }

    #[test]
    fn completion_respects_child_permissions() {
        #[derive(Clone)]
        struct PermissionSource(bool);

        impl CommandSource for PermissionSource {
            fn send_message(&self, _message: TextComponent) {}

            fn has_permission(&self, permission: &str) -> bool {
                permission == "test.manage" && self.0
            }
        }

        struct CountingProvider(Arc<AtomicUsize>);

        impl SuggestionProvider<PermissionSource> for CountingProvider {
            fn suggest(
                &self,
                _context: &CommandContext<PermissionSource>,
                builder: SuggestionsBuilder,
            ) -> Suggestions {
                self.0.fetch_add(1, Ordering::Relaxed);
                builder.suggest("123").build()
            }
        }

        let mut dispatcher = CommandDispatcher::<PermissionSource>::new();
        let executor: fn(&CommandContext<PermissionSource>) -> CommandExecutorResult = |_| Ok(1);
        let calls = Arc::new(AtomicUsize::new(0));
        dispatcher.register(
            CommandArgumentBuilder::new("warp", "Warp commands")
                .then(LiteralArgumentBuilder::new("list").executes(executor))
                .then(
                    LiteralArgumentBuilder::new("set")
                        .requires("test.manage")
                        .executes(executor),
                )
                .then(
                    RequiredArgumentBuilder::new("warp-id", IntegerArgumentType::any())
                        .requires("test.manage")
                        .suggests(CountingProvider(calls.clone()))
                        .executes(executor),
                ),
        );

        let denied = dispatcher.suggest("warp ", &PermissionSource(false));
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        assert!(!denied.iter().any(|entry| entry.suggestion == "123"));
        let allowed = dispatcher.suggest("warp ", &PermissionSource(true));
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        assert!(allowed.iter().any(|entry| entry.suggestion == "123"));
        assert!(denied.iter().any(|entry| entry.suggestion == "list"));
        assert!(!denied.iter().any(|entry| entry.suggestion == "set"));
        assert!(allowed.iter().any(|entry| entry.suggestion == "set"));
        assert!(
            dispatcher
                .execute_input("warp set", &PermissionSource(false))
                .is_err()
        );
        assert_eq!(
            dispatcher.execute_input("warp set", &PermissionSource(true)),
            Ok(1)
        );
    }

    #[test]
    fn alias_inherits_root_permission_without_root_executor() {
        #[derive(Clone)]
        struct PermissionSource(bool);

        impl CommandSource for PermissionSource {
            fn send_message(&self, _message: TextComponent) {}

            fn has_permission(&self, permission: &str) -> bool {
                permission == "test.command" && self.0
            }
        }

        let mut dispatcher = CommandDispatcher::<PermissionSource>::new();
        let executor: fn(&CommandContext<PermissionSource>) -> CommandExecutorResult = |_| Ok(1);
        dispatcher.register_with_aliases(
            CommandArgumentBuilder::new("primary", "A restricted command")
                .requires("test.command")
                .then(
                    RequiredArgumentBuilder::new("value", IntegerArgumentType::any())
                        .executes(executor),
                ),
            &["alias"],
        );
        dispatcher.register(
            CommandArgumentBuilder::new("//slash", "Another restricted command")
                .requires("test.command")
                .then(
                    RequiredArgumentBuilder::new("value", IntegerArgumentType::any())
                        .executes(executor),
                ),
        );

        let denied_commands = dispatcher.get_all_permitted_commands(&PermissionSource(false));
        let allowed_commands = dispatcher.get_all_permitted_commands(&PermissionSource(true));
        for (name, input) in [
            ("primary", "primary 1"),
            ("alias", "alias 1"),
            ("//slash", "//slash 1"),
            ("/slash", "/slash 1"),
        ] {
            assert!(!denied_commands.contains_key(name));
            assert!(allowed_commands.contains_key(name));
            assert!(
                dispatcher
                    .execute_input(input, &PermissionSource(false))
                    .is_err()
            );
            assert_eq!(
                dispatcher.execute_input(input, &PermissionSource(true)),
                Ok(1)
            );
        }
    }

    #[test]
    fn recurse() {
        struct Executor;
        impl CommandExecutor for Executor {
            fn execute(&self, _context: &CommandContext) -> CommandExecutorResult {
                Ok(1)
            }
        }

        let mut dispatcher = CommandDispatcher::new();

        let mut builder = CommandArgumentBuilder::new(
            "recurse",
            "Recurses itself, doing nothing with the numbers provided",
        )
        .executes(Executor);

        let id = builder.id();
        builder = builder.then(
            RequiredArgumentBuilder::new("value", IntegerArgumentType::any())
                .executes(Executor)
                .redirect(id),
        );

        dispatcher.register(builder);

        let source = DummySource::dummy();
        assert_eq!(dispatcher.execute_input("recurse", &source), Ok(1));
        assert_eq!(dispatcher.execute_input("recurse 4", &source), Ok(1));
        assert_eq!(dispatcher.execute_input("recurse 9 -1", &source), Ok(1));
        assert_eq!(
            dispatcher.execute_input("recurse 9 7 -6 5 -4", &source),
            Ok(1)
        );
        assert_eq!(
            dispatcher.execute_input("recurse 1 2 4 8 16 32 64 128 256 512", &source),
            Ok(1)
        );
    }

    #[test]
    fn retired_slash_commands_do_not_fall_back_to_another_owner() {
        let mut dispatcher = CommandDispatcher::new();
        let source = DummySource::dummy();
        let bare: fn(&CommandContext) -> CommandExecutorResult = |_| Ok(1);
        let slash: fn(&CommandContext) -> CommandExecutorResult = |_| Ok(2);
        dispatcher.register_with_aliases(command("paint", "").executes(bare), &["p"]);
        assert_eq!(dispatcher.try_handle_command(&source, "/paint"), Ok(1));
        let plugin = || command("//paint", "").with_source("brush").executes(slash);
        dispatcher.register_with_aliases(plugin(), &["/p"]);
        assert_eq!(dispatcher.try_handle_command(&source, "/paint"), Ok(2));
        dispatcher.deactivate_commands_from_source("brush");
        for input in ["/paint", "//paint", "/p", "//p"] {
            assert!(dispatcher.validate_command(&source, input).is_err());
            assert!(dispatcher.try_handle_command(&source, input).is_err());
        }
        assert_eq!(dispatcher.try_handle_command(&source, "paint"), Ok(1));
        dispatcher.register(plugin());
        assert_eq!(dispatcher.try_handle_command(&source, "/paint"), Ok(2));
        dispatcher.deactivate_plugin_command_and_aliases("/paint");
        assert!(dispatcher.try_handle_command(&source, "/paint").is_err());
    }

    #[test]
    fn double_slash_command_execution() {
        let mut dispatcher = CommandDispatcher::new();
        let executor: fn(&CommandContext) -> CommandExecutorResult = |_| Ok(42);

        dispatcher.register(
            CommandArgumentBuilder::new("//set", "WorldEdit set command").executes(executor),
        );

        let source = DummySource::dummy();
        // Direct execution with //set
        assert_eq!(dispatcher.execute_input("//set", &source), Ok(42));
        // Execution via /set alias (as sent by Java client for //set)
        assert_eq!(dispatcher.execute_input("/set", &source), Ok(42));
    }
}
