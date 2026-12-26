use crate::argument_builder::{ArgumentBuilder, CommandArgumentBuilder};
use crate::context::command_context::{CommandContext, CommandContextBuilder, ContextChain};
use crate::context::string_range::StringRange;
use crate::errors::command_syntax_error::CommandSyntaxError;
use crate::errors::error_types::{
    DISPATCHER_EXPECTED_ARGUMENT_SEPARATOR, DISPATCHER_UNKNOWN_ARGUMENT, DISPATCHER_UNKNOWN_COMMAND,
};
use crate::node::Redirection;
use crate::node::attached::{AttachedNode, CommandNodeId, NodeId};
use crate::node::detached::CommandDetachedNode;
use crate::node::registration::{CommandFamily, CommandScope, Registration, RegistrationError};
use crate::node::tree::{ROOT_NODE_ID, Tree};
use crate::source::{CommandSource, DummySource, ReturnValue};
use crate::string_reader::StringReader;
use crate::suggestion::suggestions::{Suggestions, SuggestionsBuilder};
use crate::suggestion::{Suggestion, SuggestionText};
use pumpkin_data::translation::java::COMMAND_CONTEXT_HERE;
use pumpkin_protocol::java::client::play::CommandSuggestion;
use pumpkin_util::text::TextComponent;
use pumpkin_util::text::click::ClickEvent;
use pumpkin_util::text::color::{Color, NamedColor};
use rustc_hash::{FxHashMap, FxHashSet};
use std::cell::OnceCell;
use std::collections::BTreeMap;
use std::sync::Arc;

pub const ARG_SEPARATOR: &str = " ";
pub const ARG_SEPARATOR_CHAR: char = ' ';

pub const USAGE_OPTIONAL_OPEN: &str = "[";
pub const USAGE_OPTIONAL_CLOSE: &str = "]";
pub const USAGE_REQUIRED_OPEN: &str = "(";
pub const USAGE_REQUIRED_CLOSE: &str = ")";
pub const USAGE_OR: &str = "|";

/// What a source can do after consuming a node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeAccess {
    Hidden,
    /// Continue with the node's own children.
    Direct,
    /// The target is unavailable, but the node itself can still execute.
    ExecuteOnly,
    /// Continue with the target's children and the modifier on `via`.
    Redirect {
        via: NodeId,
        target: NodeId,
    },
}

impl NodeAccess {
    #[must_use]
    pub const fn is_visible(self) -> bool {
        !matches!(self, Self::Hidden)
    }

    #[must_use]
    pub const fn redirect_target(self) -> Option<NodeId> {
        match self {
            Self::Redirect { target, .. } => Some(target),
            _ => None,
        }
    }
}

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
        self.disabled
            .insert(Self::normalize_command_name(name.trim_start_matches('/')));
    }

    /// Remove one family by its primary name or an actual alias.
    /// Revokes its callbacks in all snapshots, including already parsed input.
    pub(super) fn unregister_owned(&mut self, scope: &Arc<CommandScope>, name: &str) -> bool {
        let primary = self.registration_name(name);
        if self
            .tree
            .owners
            .get(primary.as_str())
            .is_some_and(|family| Arc::ptr_eq(&family.scope, scope))
            && let Some(id) = self.tree.get(&primary)
        {
            self.tree.remove_roots(vec![id.into()])
        } else {
            false
        }
    }

    /// Remove all registrations of this load in one pass. Also revoke their
    /// callbacks in all snapshots, including already parsed input.
    pub(super) fn unregister_owner(&mut self, scope: &Arc<CommandScope>) -> bool {
        let roots = self
            .tree
            .owners
            .iter()
            .filter(|(_, family)| Arc::ptr_eq(&family.scope, scope))
            .filter_map(|(name, _)| self.tree.get(name).map(NodeId::from))
            .collect();
        self.tree.remove_roots(roots)
    }

    /// Returns whether server configuration disables this name or its primary.
    #[must_use]
    pub fn is_disabled(&self, name: &str) -> bool {
        if self.disabled.is_empty() {
            return false;
        }
        let lower;
        let name = if name.bytes().any(|b| b.is_ascii_uppercase()) {
            lower = name.to_ascii_lowercase();
            lower.as_str()
        } else {
            name
        };
        self.disabled.contains(name.trim_start_matches('/'))
            || self
                .alias_target(name)
                .is_some_and(|primary| self.disabled.contains(primary.trim_start_matches('/')))
    }

    fn is_disabled_root(&self, id: NodeId) -> bool {
        !self.disabled.is_empty()
            && match &self.tree[id] {
                AttachedNode::Command(node) => self.is_disabled(&node.meta.literal),
                AttachedNode::Literal(node) if node.owned.parent == Some(ROOT_NODE_ID) => {
                    self.is_disabled(&node.meta.literal)
                }
                _ => false,
            }
    }

    /// Use one set of permission decisions while building a client tree. Links
    /// and restriction flags must agree even for stateful requirements.
    pub fn cached_access<'a>(&'a self, source: &'a S) -> impl Fn(NodeId) -> NodeAccess + 'a {
        let allowed = vec![OnceCell::new(); self.tree.len()];
        move |id| {
            self.node_access_if(id, |node| {
                *allowed[node.0.get() - 1].get_or_init(|| self.tree.can_use(node, source))
            })
        }
    }

    fn node_access_if(&self, id: NodeId, permitted: impl Fn(NodeId) -> bool) -> NodeAccess {
        if self.is_disabled_root(id) || !permitted(id) {
            return NodeAccess::Hidden;
        }
        self.redirect_access(id, permitted)
    }

    /// Resolve a command's own requirements and those of its redirect target.
    #[must_use]
    pub fn node_access(&self, id: NodeId, source: &S) -> NodeAccess {
        self.node_access_if(id, |node| self.tree.can_use(node, source))
    }

    fn redirect_access(&self, id: NodeId, permitted: impl Fn(NodeId) -> bool) -> NodeAccess {
        let Some((via, edge)) = self.tree.redirect_edge(id) else {
            return NodeAccess::Direct;
        };
        // An explicit alias has already checked its primary's requirements.
        let alias = id == via
            && matches!(&self.tree[id], AttachedNode::Command(cmd)
            if self.tree.aliases.contains_key(cmd.meta.literal.as_ref()));
        if let Some(target) = self.tree.resolve(edge)
            && (alias
                || self.tree.path_permitted(target, &|node| {
                    !self.is_disabled_root(node) && permitted(node)
                }))
        {
            NodeAccess::Redirect { via, target }
        } else if self.tree[id].command().is_some() {
            NodeAccess::ExecuteOnly
        } else {
            NodeAccess::Hidden
        }
    }

    /// Returns `true` if a command (or alias) with the given name is registered
    /// on the node-based tree.
    #[must_use]
    pub fn has_command(&self, name: &str) -> bool {
        self.tree
            .get(name)
            .is_some_and(|id| self.tree.branch_available(id.into()))
    }

    /// Collect aliases registered for a primary command.
    #[must_use]
    pub fn tree_alias_names(&self, primary: &str) -> Vec<String> {
        self.aliases_for(primary).map(str::to_owned).collect()
    }

    fn aliases_for<'a>(&'a self, primary: &'a str) -> impl Iterator<Item = &'a str> {
        self.tree
            .aliases
            .iter()
            .filter(move |(_, target)| target.eq_ignore_ascii_case(primary))
            .map(|(alias, _)| alias.as_ref())
    }

    /// Return the primary literal of a registered alias, using its exact tree spelling.
    /// A redirect with its own definition is not an alias.
    #[must_use]
    pub fn alias_target(&self, literal: &str) -> Option<&str> {
        self.tree.aliases.get(literal).map(AsRef::as_ref)
    }

    /// Resolve an alias without following unrelated redirects.
    #[must_use]
    pub fn primary_command_name(&self, name: &str) -> String {
        let name = Self::normalize_command_name(name);
        self.alias_target(&name).map(str::to_owned).unwrap_or(name)
    }

    // Accept an optional command prefix only if the exact spelling isn't
    // registered. A different owner's slash command must still win lookup.
    fn registration_name(&self, name: &str) -> String {
        let name = Self::normalize_command_name(name);
        let literal = if self.tree.get(&name).is_none() {
            name.strip_prefix('/').unwrap_or(&name)
        } else {
            &name
        };
        self.alias_target(literal).unwrap_or(literal).to_owned()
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

    /// Register a standalone command, returning its snapshot-local ID.
    pub fn register(&mut self, node: impl Into<CommandDetachedNode<S>>) -> CommandNodeId {
        self.register_with_aliases(node, &[] as &[&str])
    }

    /// Register a command and its explicit and slash aliases.
    pub fn register_with_aliases<Str: AsRef<str>>(
        &mut self,
        node: impl Into<CommandDetachedNode<S>>,
        aliases: &[Str],
    ) -> CommandNodeId {
        let mut node = node.into();
        let primary = Self::prepare_primary(&mut node);
        self.insert_family(&primary, node, aliases, &mut Vec::new())
    }

    /// Extend a command in this scope or register a new primary. Other primaries
    /// and aliases cannot be replaced. Conflicting aliases are skipped and returned.
    /// Each distinct fully qualified permission applies to the whole family.
    /// Existing literal paths can gain children, requirements or an executor.
    /// Declare an argument with all of its branches together. Its parser and
    /// suggestion provider cannot be merged. Use global IDs or the root for
    /// redirects because local indices belong to a single snapshot.
    pub(super) fn register_owned(
        &mut self,
        scope: &Arc<CommandScope>,
        mut node: CommandDetachedNode<S>,
        aliases: &[String],
        permission: Option<&str>,
    ) -> Result<Vec<String>, RegistrationError> {
        if scope.is_closed() {
            return Err(RegistrationError::Closed);
        }
        let primary = Self::prepare_primary(&mut node);
        let merging = self.tree.get(&primary).is_some();
        if merging
            && !self
                .tree
                .owners
                .get(&primary)
                .is_some_and(|family| Arc::ptr_eq(&family.scope, scope))
        {
            return Err(RegistrationError::Occupied(node.meta.literal.into_owned()));
        }
        self.tree.validate_registration(&node)?;
        let family = self
            .tree
            .owners
            .entry(Arc::clone(&primary))
            .or_insert_with(|| CommandFamily::new(scope.clone()));
        if let Some(permission) = permission {
            family.require(&mut node, permission);
        }
        let mut conflicts = Vec::new();
        self.insert_family(&primary, node, aliases, &mut conflicts);
        Ok(conflicts)
    }

    fn prepare_primary(node: &mut CommandDetachedNode<S>) -> Arc<str> {
        let literal = node.meta.literal.to_mut();
        literal.make_ascii_lowercase();
        node.meta.literal_lowercase.clone_from(literal);
        Arc::from(literal.as_str())
    }

    fn insert_family<Str: AsRef<str>>(
        &mut self,
        name: &Arc<str>,
        node: CommandDetachedNode<S>,
        aliases: &[Str],
        conflicts: &mut Vec<String>,
    ) -> CommandNodeId {
        let merging = self.has_command(name);
        let id = self.tree.add_child_to_root(node);
        if merging {
            // Aliases share the merged executor and all its access checks.
            let alias_ids: Vec<_> = self
                .aliases_for(name)
                .filter_map(|alias| self.tree.get(alias))
                .collect();
            for alias_id in alias_ids {
                let command = self.tree[id].owned.command.clone();
                let requirements = self.tree[id].owned.requirements.clone();
                self.tree[alias_id].owned.command = command;
                self.tree[alias_id].owned.requirements = requirements;
            }
        }
        let slash_primary = name.starts_with('/').then_some(name.as_ref());
        for literal in slash_primary
            .into_iter()
            .chain(aliases.iter().map(AsRef::as_ref))
        {
            let alias = literal.to_ascii_lowercase();
            let alternate = alias
                .strip_prefix("//")
                .map(|tail| format!("/{tail}"))
                .or_else(|| alias.strip_prefix('/').map(|tail| format!("//{tail}")));
            for candidate in std::iter::once(alias).chain(alternate) {
                if candidate == name.as_ref()
                    || self.alias_target(&candidate) == Some(name.as_ref())
                {
                    continue;
                }
                if self.tree.get(&candidate).is_some() {
                    conflicts.push(candidate);
                    continue;
                }
                let alias = Arc::from(candidate.as_str());
                let main = &self.tree[id];
                let mut builder =
                    CommandArgumentBuilder::new(candidate, main.meta.description.clone())
                        .overwrite_requirements(main.owned.requirements.clone());
                if let Some(command) = &main.owned.command {
                    builder = builder.executes_arc(command.clone());
                }
                let mut alias_node = builder.redirect(Redirection::Local(id.into())).build();
                // Removing the primary's outgoing redirect must not sever
                // the alias's own redirect to surviving local children.
                if let Some(family) = self.tree.owners.get(name) {
                    alias_node.owned.registration = Some(Registration::new(&family.scope));
                }
                self.tree.add_child_to_root(alias_node);
                self.tree.aliases.insert(alias, Arc::clone(name));
            }
        }
        id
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
            let access = self.node_access(child, &source);
            if !access.is_visible() {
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
            if access != NodeAccess::ExecuteOnly
                && reader.can_read_chars(if access == NodeAccess::Direct { 1 } else { 2 })
            {
                reader.skip();
                if let NodeAccess::Redirect { via, target } = access {
                    if via != child {
                        context.modifier = self.tree[via].modifier().clone();
                        context.forks = self.tree[via].forks();
                    }
                    let child_context =
                        CommandContextBuilder::new(self, source, target, reader.cursor());
                    let parsed = self.parse_nodes(target, &mut reader, &child_context);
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
    /// If the input starts with one slash (`/`), it is removed
    /// inside the call itself.
    pub fn handle_command(&self, source: &S, mut input: &str) {
        // If input starts with '/', but the command with that leading slash is NOT
        // registered, while the stripped command IS registered (or if it's an unknown command
        // starting with a single slash, e.g. from console input), strip one leading slash.
        // For double-slash commands like WorldEdit's `//set`, the client sends `/set`, which
        // matches a registered `/set` or `//set` command and preserves the slash.
        if let Some(sliced) = input.strip_prefix('/') {
            let first_token = input.split_whitespace().next().unwrap_or("");
            let sliced_token = sliced.split_whitespace().next().unwrap_or("");
            if !self.has_command(first_token)
                && (self.has_command(sliced_token) || !first_token.starts_with("//"))
            {
                input = sliced;
            }
        }

        self.handle_command_input(source, input);
    }

    /// Dispatch input whose command prefix has already been consumed, as
    /// in player packets. Any remaining slash is part of the literal.
    pub fn handle_command_input(&self, source: &S, input: &str) {
        if let Err(error) = self.execute_input(input, source) {
            Self::send_error_to_source(source, error, input);
        }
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
            let i = context.input.len().min(context.cursor);

            let mut error_text = TextComponent::empty()
                .color(Color::Named(NamedColor::Gray))
                .click_event(ClickEvent::SuggestCommand {
                    command: format!("/{command}").into(),
                });

            if i > 10 {
                error_text = error_text.add_text("...");
            }

            let start = i.saturating_sub(10);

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

    fn retired_path(&self, context: &CommandContext<S>, via: Option<NodeId>) -> bool {
        if self.tree.owners.is_empty() {
            return false;
        }
        via.is_some_and(|id| self.tree.redirect_retired(id))
            || std::iter::successors(Some(context), |stage| stage.child.as_deref()).any(|stage| {
                !self.tree.branch_available(stage.root)
                    || stage
                        .nodes
                        .iter()
                        .any(|node| !self.tree.branch_available(node.node))
                    || (stage.child.is_some()
                        && stage
                            .nodes
                            .last()
                            .is_some_and(|last| self.tree.redirect_retired(last.node)))
            })
    }

    /// Complete an input parsed against this dispatcher at the given cursor.
    #[must_use]
    pub fn get_completion_suggestions(
        &self,
        parsing_result: ParsingResult<'_, S>,
        cursor: usize,
    ) -> Suggestions {
        if !std::ptr::eq(self, parsing_result.context.dispatcher) {
            // Node IDs belong to the dispatcher which parsed the input.
            return Suggestions::empty();
        }
        let context = parsing_result.context;
        let full_input = parsing_result.reader.string();
        let truncated_input = &full_input[..cursor.min(full_input.len())];
        let node_before_cursor = context.find_suggestion_context(cursor);
        let parent = node_before_cursor.parent;
        let start = node_before_cursor
            .starting_position
            .min(truncated_input.len());

        // A trailing space can follow a redirect without a child context.
        // Only recheck that edge if we actually use its target for completion.
        let (via, suggestion_parent) =
            match self.redirect_access(parent, |id| self.tree.can_use(id, &context.source)) {
                NodeAccess::Redirect { via, target } => (Some(via), target),
                NodeAccess::Direct => (None, parent),
                NodeAccess::Hidden | NodeAccess::ExecuteOnly => return Suggestions::empty(),
            };
        let context = context.build(truncated_input);
        if self.retired_path(&context, via) || !self.tree.branch_available(suggestion_parent) {
            return Suggestions::empty();
        }
        let children = self.tree[suggestion_parent].children_ref();
        let mut suggestions = Vec::new();
        // Compare literals against one prefix, preserving their order relative
        // to provider results when suggestions differ only in case.
        let range = StringRange::between(start, truncated_input.len());
        let remaining = &truncated_input[start..];
        let mut prefix = None;
        for &child in children.values() {
            let (name, lowercase) = match &self.tree[child] {
                AttachedNode::Root(_) => continue,
                AttachedNode::Literal(node) => (&node.meta.literal, &node.meta.literal_lowercase),
                AttachedNode::Command(node) => (&node.meta.literal, &node.meta.literal_lowercase),
                AttachedNode::Argument(node) => {
                    if !self.node_access(child, &context.source).is_visible()
                        || !node.owned.is_active()
                    {
                        continue;
                    }
                    let builder = SuggestionsBuilder::new(truncated_input, start);
                    suggestions.push((
                        child,
                        if let Some(provider) = node.meta.suggestion_provider.as_ref() {
                            provider.suggest(&context, builder)
                        } else {
                            node.meta.argument_type.list_suggestions(&context, builder)
                        },
                    ));
                    continue;
                }
            };
            let prefix = prefix.get_or_insert_with(|| remaining.to_lowercase());
            if !lowercase.starts_with(prefix.as_str())
                || !self.node_access(child, &context.source).is_visible()
            {
                continue;
            }
            if name == remaining {
                suggestions.push((child, Suggestions::empty()));
            } else {
                let suggestion = Suggestion::without_tooltip(range, name.as_ref());
                suggestions.push((child, Suggestions::new(range, vec![suggestion])));
            }
        }

        // A provider can unregister its command while producing suggestions.
        if self.retired_path(&context, via) || !self.tree.branch_available(suggestion_parent) {
            return Suggestions::empty();
        }
        // A later predicate can remove an earlier candidate. Do not rerun predicates.
        if !self.tree.owners.is_empty() {
            suggestions.retain(|(id, _)| self.tree.branch_available(*id));
        }
        if suggestions.len() == 1 {
            return suggestions.pop().unwrap().1;
        }
        Suggestions::merge(
            full_input,
            suggestions.into_iter().map(|(_, result)| result),
        )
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
                suggestion: match suggestion.text {
                    SuggestionText::Text(text)
                    | SuggestionText::Integer {
                        cached_text: text, ..
                    } => text,
                },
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
            if !self.tree.branch_available(command.into())
                || self.is_disabled(&meta.literal_lowercase)
            {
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
            if self.node_access(command.into(), source).is_visible() {
                let meta = &self.tree[command].meta;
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

    /// Gets the description and usage of commands from a specific plugin.
    /// Only returns commands that the source has permission to use.
    #[must_use]
    pub fn get_all_permitted_commands_usage_by_plugin(
        &self,
        source: &S,
        plugin_name: &str,
    ) -> BTreeMap<&str, (&str, Box<str>)> {
        self.tree
            .owners
            .iter()
            .filter(|(_, family)| family.scope.name == plugin_name)
            .filter_map(|(name, _)| {
                let id = self.tree.get(name)?;
                let literal = self.tree[id].meta.literal.as_ref();
                self.get_permitted_command_usage(source, literal)
                    .map(|usage| (literal, usage))
            })
            .collect()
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
        for &child in self.tree[node].children_ref().values() {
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
        let access = if redirector_usage_text.is_some() {
            // The redirect already checked this path. Follow only one edge per token.
            NodeAccess::Direct
        } else {
            self.node_access(node, source)
        };
        if !access.is_visible() {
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

        if !deep && access != NodeAccess::ExecuteOnly {
            if let Some(target) = access.redirect_target() {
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
            let mut children = Vec::new();
            for &child in self.tree[node].children_ref().values() {
                if self.node_access(child, source).is_visible() {
                    children.push(child);
                }
            }

            if children.len() == 1 {
                let child = children[0];
                if let Some(child_usage_text) =
                    self.get_usage_recursive(child, source, child_optional, true, None)
                {
                    return Some(format!("{usage_text}{ARG_SEPARATOR}{child_usage_text}"));
                }
            } else if !children.is_empty() {
                let mut child_usages = Vec::new();
                // TODO: Optimize this set algorithm while keeping insertion order.
                for child in children {
                    if let Some(child_usage_text) =
                        self.get_usage_recursive(child, source, child_optional, true, None)
                        && !child_usages.contains(&child_usage_text)
                    {
                        child_usages.push(child_usage_text);
                    }
                }
                if child_usages.len() == 1 {
                    let mut child_usage = child_usages.pop().unwrap_or_default();
                    if is_optional {
                        child_usage =
                            format!("{USAGE_OPTIONAL_OPEN}{child_usage}{USAGE_OPTIONAL_CLOSE}");
                    }
                    return Some(format!("{usage_text}{ARG_SEPARATOR}{child_usage}"));
                } else if !child_usages.is_empty() {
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
    use pumpkin_util::text::TextComponent;

    use crate::argument_builder::{
        ArgumentBuilder, CommandArgumentBuilder, LiteralArgumentBuilder, RequiredArgumentBuilder,
    };
    use crate::argument_types::core::integer::IntegerArgumentType;
    use crate::context::command_context::CommandContext;
    use crate::errors::error_types::DISPATCHER_UNKNOWN_COMMAND;
    use crate::node::dispatcher::CommandDispatcher;
    use crate::node::{CommandExecutor, CommandExecutorResult};
    use crate::source::{CommandSource, DummySource};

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
        use super::{Arc, CommandScope};

        let mut dispatcher = CommandDispatcher::new();
        let load = || Arc::new(CommandScope::new("test-plugin"));
        let first = load();
        let source = DummySource::dummy();
        let run: fn(&CommandContext) -> CommandExecutorResult = |_| Ok(1);
        let command =
            || CommandArgumentBuilder::new("Plugin-Command", "A plugin command").executes(run);
        let aliases = ["Plugin-Alias".to_string()];
        let original = command().then(LiteralArgumentBuilder::new("old").executes(run));
        dispatcher
            .register_owned(&first, original.build(), &aliases, None)
            .unwrap();
        assert_eq!(dispatcher.execute_input("plugin-alias old", &source), Ok(1));
        assert!(dispatcher.unregister_owner(&first));
        assert_eq!(dispatcher.tree.len(), 1);

        let second = load();
        dispatcher
            .register_owned(&second, command().build(), &aliases, None)
            .unwrap();
        assert!(!dispatcher.unregister_owner(&first));
        assert!(
            dispatcher
                .get_all_permitted_commands_usage_by_plugin(&source, "test-plugin")
                .contains_key("plugin-command")
        );
        assert_eq!(
            dispatcher.tree_alias_names("PLUGIN-COMMAND"),
            ["plugin-alias"]
        );
        for name in ["plugin-command", "plugin-alias"] {
            assert!(
                dispatcher
                    .execute_input(&format!("{name} old"), &source)
                    .is_err()
            );
            assert_eq!(dispatcher.execute_input(name, &source), Ok(1));
        }
        assert!(dispatcher.unregister_owned(&second, "PLUGIN-ALIAS"));
        assert_eq!(dispatcher.tree.len(), 1);
        dispatcher.disable_command("PLUGIN-COMMAND");
        dispatcher
            .register_owned(&load(), command().build(), &aliases, None)
            .unwrap();
        for name in ["plugin-command", "plugin-alias"] {
            assert!(
                dispatcher
                    .execute_input(name, &source)
                    .is_err_and(|error| error.error_type == &DISPATCHER_UNKNOWN_COMMAND)
            );
        }
    }

    #[test]
    fn player_input_does_not_fall_back_to_an_unrelated_command_after_unload() {
        use super::{Arc, CommandScope};
        use crate::argument_builder::command;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let mut dispatcher = CommandDispatcher::new();
        let source = DummySource::dummy();
        let primary = Arc::new(CommandScope::default());
        let slashed = Arc::new(CommandScope::default());
        let hits = Arc::new([AtomicUsize::new(0), AtomicUsize::new(0)]);
        for (index, scope, name) in [(0, &primary, "clear"), (1, &slashed, "//clear")] {
            let calls = Arc::clone(&hits);
            let node = command(name, "").executes(move |_: &CommandContext| {
                calls[index].fetch_add(1, Ordering::Relaxed);
                Ok(1)
            });
            dispatcher
                .register_owned(scope, node.build(), &[], None)
                .unwrap();
        }
        dispatcher.handle_command_input(&source, "/clear");
        assert_eq!(hits[1].load(Ordering::Relaxed), 1);
        assert!(!dispatcher.unregister_owned(&primary, "/clear"));
        assert!(dispatcher.unregister_owned(&slashed, "/clear"));
        dispatcher.handle_command_input(&source, "/clear");
        assert_eq!(hits[0].load(Ordering::Relaxed), 0);
        assert_eq!(hits[1].load(Ordering::Relaxed), 1);
        dispatcher.handle_command(&source, "/clear");
        assert_eq!(hits[0].load(Ordering::Relaxed), 1);
        assert!(dispatcher.unregister_owned(&primary, "/CLEAR"));
    }

    #[test]
    fn extending_a_command_preserves_independent_redirect_requirements() {
        use crate::argument_builder::{command, literal};
        let mut dispatcher = CommandDispatcher::new();
        let source = DummySource::dummy();
        let base = dispatcher.register(
            command("base", "").then(literal("run").executes(|_: &CommandContext| Ok(7))),
        );
        dispatcher.register(
            command("via", "")
                .requires(|_: &DummySource| false)
                .redirect(base),
        );
        dispatcher.register(command("base", "").then(literal("extra")));
        assert!(dispatcher.alias_target("via").is_none());
        assert!(dispatcher.execute_input("via run", &source).is_err());
        assert!(dispatcher.suggest("via ", &source).is_empty());
    }

    #[test]
    fn redirects_cannot_enter_restricted_branches_but_can_keep_their_own_executor() {
        use super::{Arc, CommandScope};
        use crate::argument_builder::{command, literal};

        let mut dispatcher = CommandDispatcher::new();
        let source = DummySource::dummy();
        let run = |_: &CommandContext| Ok(1);
        let nested = literal("tools").then(literal("run").executes(run));
        let target = nested.id();
        dispatcher.register(
            command("admin", "")
                .requires(|_: &DummySource| false)
                .then(nested),
        );
        let scope = Arc::new(CommandScope::new("demo"));
        dispatcher
            .register_owned(
                &scope,
                command("via", "").redirect(target).build(),
                &["alias".into()],
                None,
            )
            .unwrap();
        let disabled =
            dispatcher.register(command("disabled", "").then(literal("run").executes(run)));
        dispatcher.register(command("direct", "").executes(run).redirect(disabled));
        dispatcher.disable_command("disabled");
        for name in ["via", "alias", "direct"] {
            assert!(
                dispatcher
                    .execute_input(&format!("{name} run"), &source)
                    .is_err()
            );
            assert!(dispatcher.suggest(&format!("{name} "), &source).is_empty());
        }
        let listing = dispatcher.get_all_permitted_commands_usage(&source);
        assert!(!listing.contains_key("via"));
        assert!(!listing.contains_key("alias"));
        assert_eq!(listing["direct"].1.as_ref(), "/direct");
        assert_eq!(dispatcher.execute_input("direct", &source), Ok(1));
    }

    #[test]
    fn completions_skip_unrelated_and_disabled_predicates() {
        use crate::argument_builder::command;
        let mut dispatcher = CommandDispatcher::new();
        dispatcher.register(command("help", ""));
        for name in ["unrelated", "held"] {
            dispatcher.register(
                command(name, "")
                    .requires(|_: &DummySource| -> bool { panic!("unexpected permission check") }),
            );
        }
        dispatcher.disable_command("held");
        let matches = dispatcher.suggest("he", &DummySource::dummy());
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].suggestion, "help");
    }

    #[test]
    fn usage_of_cyclic_redirects_terminates() {
        use crate::argument_builder::command;
        let mut dispatcher = CommandDispatcher::new();
        let first = command("first", "");
        let second = dispatcher.register(command("second", "").redirect(first.id()));
        dispatcher.register(first.redirect(second));
        let usage = dispatcher.get_all_permitted_commands_usage(&DummySource::dummy());
        assert_eq!(usage["first"].1.as_ref(), "/first");
        assert_eq!(usage["second"].1.as_ref(), "/second");
    }

    #[test]
    fn removing_a_family_preserves_other_owners_and_redirects() {
        use super::{Arc, CommandScope};
        use crate::node::Redirection;
        let mut dispatcher = CommandDispatcher::<DummySource>::new();
        let scope_a = Arc::new(CommandScope::default());
        let scope_b = Arc::new(CommandScope::default());
        let command = |name| CommandArgumentBuilder::new(name, "").build();
        dispatcher.register(command("builtin"));
        assert!(
            dispatcher
                .register_owned(&scope_a, command("builtin"), &[], None)
                .is_err()
        );
        dispatcher
            .register_owned(&scope_a, command("//first"), &["x".into()], None)
            .unwrap();
        assert!(
            dispatcher
                .register_owned(&scope_b, command("x"), &[], None)
                .is_err()
        );
        assert_eq!(
            dispatcher
                .register_owned(&scope_b, command("second"), &["X".into(), "y".into()], None)
                .unwrap(),
            ["x"]
        );
        let mut dispatcher = CommandDispatcher::from_existing_tree(dispatcher.tree);
        assert_eq!(dispatcher.primary_command_name("x"), "//first");
        assert!(!dispatcher.unregister_owned(&scope_b, "x"));
        let first = dispatcher.tree.get("//first").unwrap();
        let global = dispatcher.tree[first].owned.global_id;
        dispatcher
            .register_owned(
                &scope_b,
                CommandArgumentBuilder::new("dependent", "")
                    .redirect(Redirection::Global(global))
                    .build(),
                &[],
                None,
            )
            .unwrap();
        let last = dispatcher.tree.get("dependent").unwrap().into();
        assert_eq!(
            dispatcher.tree.resolve(Redirection::Local(last)),
            Some(last)
        );
        assert!(dispatcher.unregister_owned(&scope_a, "X"));
        for name in ["/first", "//first", "x", "dependent"] {
            assert!(!dispatcher.has_command(name));
        }
        assert_eq!(dispatcher.tree.resolve(Redirection::Global(global)), None);
        let alias = dispatcher.tree.get("y").unwrap();
        assert_eq!(
            dispatcher
                .tree
                .resolve(dispatcher.tree[alias].redirect.unwrap()),
            dispatcher.tree.get("second").map(Into::into)
        );
        assert!(dispatcher.unregister_owner(&scope_b));
        assert_eq!(dispatcher.tree.len(), 2);
        assert!(dispatcher.has_command("builtin"));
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
