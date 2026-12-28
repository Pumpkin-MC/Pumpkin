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

/// How command parsing can continue from a node for this source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeAccess {
    /// The source cannot use this node.
    Hidden,
    /// Continue with the node's own children.
    Direct,
    /// The target is unavailable, but the node itself can still execute.
    ExecuteOnly,
    /// Continue with the target's children.
    Redirect {
        /// Supplies the modifier and fork flag. An alias can inherit both from its primary.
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

    // Configured names stay disabled across plugin reloads.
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

    /// Disables a name and any aliases that use it as their primary command.
    pub fn disable_command(&mut self, name: impl Into<String>) {
        let name = name.into();
        self.disabled
            .insert(Self::normalize_command_name(name.trim_start_matches('/')));
    }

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

    /// Caches permission checks for one command list. Aliases share their primary's
    /// requirements, but each alias can be disabled independently.
    pub fn cached_access<'a>(&'a self, source: &'a S) -> impl Fn(NodeId) -> NodeAccess + 'a {
        let allowed = vec![OnceCell::new(); self.tree.len()];
        move |id| {
            self.node_access_if(id, |node| {
                let primary = self.tree.alias_primary(node).unwrap_or(node);
                *allowed[primary.0.get() - 1].get_or_init(|| self.tree.can_use(primary, source))
            })
        }
    }

    fn node_access_if(&self, id: NodeId, permitted: impl Fn(NodeId) -> bool) -> NodeAccess {
        if self.is_disabled_root(id) || !permitted(id) {
            return NodeAccess::Hidden;
        }
        self.redirect_access(id, permitted)
    }

    /// Checks this node's requirements and the path to its redirect target.
    #[must_use]
    pub fn node_access(&self, id: NodeId, source: &S) -> NodeAccess {
        self.node_access_with_input(id, source, "")
    }

    fn node_access_with_input(&self, id: NodeId, source: &S, input: &str) -> NodeAccess {
        self.node_access_if(id, |node| self.tree.can_use_with_input(node, source, input))
    }

    fn redirect_access(&self, id: NodeId, permitted: impl Fn(NodeId) -> bool) -> NodeAccess {
        let Some(edge) = self.tree.active_redirect(id) else {
            return NodeAccess::Direct;
        };
        let (via, edge) = if let Some(primary) = self.tree.alias_primary(id) {
            // Only a redirect beyond the primary needs another permission check.
            let Some(redirect) = self.tree.active_redirect(primary) else {
                return NodeAccess::Redirect {
                    via: id,
                    target: primary,
                };
            };
            (primary, redirect)
        } else {
            (id, edge)
        };
        if let Some(target) = self.tree.resolve(edge)
            && self.tree.path_permitted(target, &|node| {
                !self.is_disabled_root(node) && permitted(node)
            })
        {
            NodeAccess::Redirect { via, target }
        } else if self.tree[id].command().is_some() {
            NodeAccess::ExecuteOnly
        } else {
            NodeAccess::Hidden
        }
    }

    /// Checks whether a command or alias is registered and still active.
    #[must_use]
    pub fn has_command(&self, name: &str) -> bool {
        self.tree
            .get(name)
            .is_some_and(|id| self.tree.branch_available(id.into()))
    }

    /// Lists the aliases registered for a primary command.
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

    /// Looks up a registered alias by its exact spelling, ignoring independent redirects.
    #[must_use]
    pub fn alias_target(&self, literal: &str) -> Option<&str> {
        self.tree.aliases.get(literal).map(AsRef::as_ref)
    }

    /// Returns the primary name of an alias or the normalized input name.
    #[must_use]
    pub fn primary_command_name(&self, name: &str) -> String {
        let name = Self::normalize_command_name(name);
        self.alias_target(&name).map(str::to_owned).unwrap_or(name)
    }

    // A registered slash literal takes precedence over stripping the command prefix.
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

    /// Registers a standalone command and returns its ID in this tree.
    pub fn register(&mut self, node: impl Into<CommandDetachedNode<S>>) -> CommandNodeId {
        self.register_with_aliases(node, &[] as &[&str])
    }

    /// Registers a command and its aliases, skipping conflicting aliases.
    /// A leading slash also requests the alternate spelling, such as `/set` for `//set`.
    pub fn register_with_aliases<Str: AsRef<str>>(
        &mut self,
        node: impl Into<CommandDetachedNode<S>>,
        aliases: &[Str],
    ) -> CommandNodeId {
        let mut node = node.into();
        let primary = Self::prepare_primary(&mut node);
        self.insert_family(&primary, node, aliases, &mut Vec::new())
    }

    fn alternate_slash_name(name: &str) -> Option<String> {
        let base = name.strip_prefix('/')?;
        Some(
            base.strip_prefix('/')
                .map_or_else(|| format!("//{base}"), |base| format!("/{base}")),
        )
    }

    pub(super) fn check_new_names(
        &self,
        primary: &str,
        aliases: &[String],
    ) -> Result<(), RegistrationError> {
        let mut names = FxHashSet::default();
        for name in std::iter::once(primary).chain(aliases.iter().map(String::as_str)) {
            let name = Self::normalize_command_name(name);
            let alternate = Self::alternate_slash_name(&name);
            for candidate in std::iter::once(name).chain(alternate) {
                if self.tree.get(&candidate).is_some() {
                    return Err(RegistrationError::Occupied(candidate));
                }
                if !names.insert(candidate.clone()) {
                    return Err(RegistrationError::DuplicateName(candidate));
                }
            }
        }
        Ok(())
    }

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
        for name in
            std::iter::once(node.meta.literal.as_ref()).chain(aliases.iter().map(String::as_str))
        {
            if name.starts_with("///")
                || name.trim_start_matches('/').is_empty()
                || name.contains(char::is_whitespace)
            {
                return Err(RegistrationError::InvalidName(name.to_owned()));
            }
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
            // Existing aliases must pick up the extended command's requirements and executor.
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
            let alternate = Self::alternate_slash_name(&alias);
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
                // The alias must still reach local children if the primary loses its redirect.
                if let Some(family) = self.tree.owners.get(name) {
                    alias_node.owned.registration = Some(Registration::new(&family.scope));
                }
                self.tree.add_child_to_root(alias_node);
                self.tree.aliases.insert(alias, Arc::clone(name));
            }
        }
        id
    }

    /// Parses and executes a command for this source.
    ///
    /// # Errors
    /// Returns an error for invalid input, unavailable commands or failed execution.
    /// After a fork, only successful branches count toward the result.
    pub fn execute_input(&self, input: &str, source: &S) -> Result<i32, CommandSyntaxError> {
        let reader = StringReader::new(input);

        if self.is_disabled(Self::command_name(input)) {
            return Err(Self::unknown_command_error(&reader));
        }

        self.execute_reader(&reader, source)
    }

    /// Executes a command from the reader's current position without advancing it.
    ///
    /// # Errors
    /// Returns the same errors as [`Self::execute_input`].
    pub fn execute_reader(
        &self,
        reader: &StringReader<'_>,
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

    /// Parses a command without executing it.
    #[must_use]
    pub fn parse_input(&self, command: &str, source: &S) -> ParsingResult<'_, S> {
        self.parse(&StringReader::new(command), source)
    }

    /// Parses from the reader's current position without advancing it.
    pub fn parse(&self, reader: &StringReader<'_>, source: &S) -> ParsingResult<'_, S> {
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
        original_reader: &StringReader<'_>,
        context_so_far: &CommandContextBuilder<'a, S>,
    ) -> ParsingResult<'a, S> {
        let source = context_so_far.source.clone();
        let mut errors: FxHashMap<NodeId, CommandSyntaxError> = FxHashMap::default();
        let mut potentials: Vec<ParsingResult<'a, S>> = Vec::new();

        for child in self.tree.get_relevant_nodes(original_reader, node) {
            let access = self.node_access_with_input(child, &source, original_reader.string());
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
                    let parsed = self.parse_nodes(target, &reader, &child_context);
                    context.with_child(parsed.context);
                    return ParsingResult {
                        context,
                        errors: parsed.errors,
                        reader: parsed.reader,
                    };
                }
                let parsed = self.parse_nodes(child, &reader, &context);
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

    /// Strips an optional command prefix, preserving registered names such as `/set`.
    #[must_use]
    pub fn strip_command_prefix<'a>(&self, input: &'a str) -> &'a str {
        if let Some(sliced) = input.strip_prefix('/')
            // Retired literals in an older snapshot still reserve their original spelling.
            && self.tree.get(Self::command_name(input)).is_none()
            && self
                .tree
                .get(Self::command_name(sliced))
                .is_none_or(|id| self.tree[id].allow_slash_fallback)
            && (!sliced.starts_with('/') || self.has_command(Self::command_name(sliced)))
        {
            return sliced;
        }
        input
    }

    /// Dispatches a command with an optional leading slash and reports errors to the source.
    /// For player packets whose prefix is already removed, use [`Self::handle_command_input`].
    pub fn handle_command(&self, source: &S, input: &str) {
        let _ = self.try_handle_command(source, input);
    }

    /// Dispatches a command with an optional leading slash and reports errors to the source.
    ///
    /// # Errors
    /// Returns the parse or execution error sent to the source.
    pub fn try_handle_command(&self, source: &S, input: &str) -> Result<i32, CommandSyntaxError> {
        self.try_handle_command_input(source, self.strip_command_prefix(input))
    }

    /// Dispatches input verbatim, treating any remaining slash as part of the name.
    pub fn handle_command_input(&self, source: &S, input: &str) {
        let _ = self.try_handle_command_input(source, input);
    }

    /// Dispatches input whose chat prefix has already been removed.
    ///
    /// # Errors
    /// Returns the parse or execution error sent to the source.
    pub fn try_handle_command_input(
        &self,
        source: &S,
        input: &str,
    ) -> Result<i32, CommandSyntaxError> {
        self.execute_input(input, source).inspect_err(|error| {
            Self::send_error_to_source(source, error.clone(), input);
        })
    }

    /// Parses and checks the executable path without invoking executors or redirect modifiers.
    ///
    /// # Errors
    /// Returns a syntax error if the command is unavailable or incomplete.
    pub fn validate_command(&self, source: &S, input: &str) -> Result<(), CommandSyntaxError> {
        let input = self.strip_command_prefix(input);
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

    /// Returns completions at the end of the parsed input.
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

    /// Returns completions at a byte offset in the parsed input.
    /// Results from a different dispatcher snapshot yield no suggestions.
    ///
    /// # Panics
    /// Panics if `cursor` precedes the start of the parse.
    #[must_use]
    pub fn get_completion_suggestions(
        &self,
        parsing_result: ParsingResult<'_, S>,
        cursor: usize,
    ) -> Suggestions {
        if !std::ptr::eq(self, parsing_result.context.dispatcher) {
            return Suggestions::empty();
        }
        let context = parsing_result.context;
        let full_input = parsing_result.reader.string();
        let cursor = full_input.floor_char_boundary(cursor);
        let truncated_input = &full_input[..cursor];
        let node_before_cursor = context.find_suggestion_context(cursor);
        let parent = node_before_cursor.parent;
        let start = node_before_cursor
            .starting_position
            .min(truncated_input.len());

        // If parsing already entered the target's context, its root supplies the
        // children directly. Follow a redirect only where parsing stopped.
        let (via, suggestion_parent) = if start > context.last_child().range.end {
            match self.redirect_access(parent, |id| {
                self.tree
                    .can_use_with_input(id, &context.source, truncated_input)
            }) {
                NodeAccess::Redirect { via, target } => (Some(via), target),
                NodeAccess::Direct => (None, parent),
                NodeAccess::Hidden | NodeAccess::ExecuteOnly => return Suggestions::empty(),
            }
        } else {
            (None, parent)
        };
        let context = context.build(truncated_input);
        if self.retired_path(&context, via) || !self.tree.branch_available(suggestion_parent) {
            return Suggestions::empty();
        }
        let children = self.tree[suggestion_parent].children_ref();
        let mut suggestions = Vec::new();
        let range = StringRange::between(start, truncated_input.len());
        let remaining = &truncated_input[start..];
        let mut prefix = None;
        for &child in children.values() {
            let (name, lowercase) = match &self.tree[child] {
                AttachedNode::Root(_) => continue,
                AttachedNode::Literal(node) => {
                    if let Some(provider) = &node.meta.suggestion_provider {
                        if self
                            .node_access_with_input(child, &context.source, truncated_input)
                            .is_visible()
                            && node.owned.is_active()
                        {
                            let builder = SuggestionsBuilder::new(truncated_input, start);
                            suggestions.push((child, provider.suggest(&context, builder)));
                        }
                        continue;
                    }
                    (&node.meta.literal, &node.meta.literal_lowercase)
                }
                AttachedNode::Command(node) => (&node.meta.literal, &node.meta.literal_lowercase),
                AttachedNode::Argument(node) => {
                    if !self
                        .node_access_with_input(child, &context.source, truncated_input)
                        .is_visible()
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
                || !self
                    .node_access_with_input(child, &context.source, truncated_input)
                    .is_visible()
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
        // A later predicate may have removed an earlier candidate.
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

    /// Returns suggestions for the end of the input, without the replacement range.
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

    /// Lists enabled commands and aliases without checking source permissions.
    #[must_use]
    pub fn get_all_commands(&self) -> BTreeMap<&str, &str> {
        self.command_descriptions(|id| !self.is_disabled_root(id))
    }

    /// Lists permitted commands and aliases by name, with their descriptions.
    #[must_use]
    pub fn get_all_permitted_commands(&self, source: &S) -> BTreeMap<&str, &str> {
        let access = self.cached_access(source);
        self.command_descriptions(|id| access(id).is_visible())
    }

    fn command_descriptions(&self, include: impl Fn(NodeId) -> bool) -> BTreeMap<&str, &str> {
        let mut roots = self.tree.get_root_children();
        roots.retain(|&id| include(id.into()));
        // A permission check can unregister a command that passed an earlier check.
        roots
            .into_iter()
            .filter(|&id| self.tree.branch_available(id.into()))
            .map(|id| {
                let meta = &self.tree[id].meta;
                (meta.literal_lowercase.as_str(), meta.description.as_ref())
            })
            .collect()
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

    /// Returns the plugin that owns a primary command or alias, if any.
    #[must_use]
    pub fn command_owner(&self, name: &str) -> Option<&str> {
        self.tree
            .owners
            .get(self.alias_target(name).unwrap_or(name))
            .map(|family| family.scope.name.as_str())
    }

    /// Lists each permitted command once, with its enabled aliases.
    pub fn get_permitted_command_summaries(
        &self,
        source: &S,
    ) -> impl Iterator<Item = (&super::CommandNodeMetadata, String, Vec<String>)> {
        let mut commands = BTreeMap::new();
        let mut aliases = FxHashMap::<_, Vec<String>>::default();
        for id in self.tree.get_root_children() {
            let meta = &self.tree[id].meta;
            if let Some(primary) = self.tree.alias_primary(id.into()) {
                if !self.is_disabled(&meta.literal) && self.tree.branch_available(id.into()) {
                    aliases
                        .entry(primary)
                        .or_default()
                        .push(meta.literal.to_string());
                }
            } else if let Some(usage) = self.get_usage_of_command(id, source) {
                commands.insert(&meta.literal, (id, meta, usage));
            }
        }
        commands.into_values().filter_map(move |(id, meta, usage)| {
            if !self.tree.branch_available(id.into()) {
                return None;
            }
            let mut names = aliases.remove(&NodeId::from(id)).unwrap_or_default();
            names.sort_unstable();
            Some((meta, usage, names))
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
        self.node_usage(command_node.into(), source, false)
            .map(|mut usage| {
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
            if let Some(usage) = self.node_usage(child, source, is_optional) {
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

    fn node_usage(&self, node: NodeId, source: &S, optional: bool) -> Option<String> {
        let access = self.node_access(node, source);
        if !access.is_visible() {
            return None;
        }
        let label = |id: NodeId, optional| {
            let text = self.tree[id].usage_text();
            if optional {
                format!("{USAGE_OPTIONAL_OPEN}{text}{USAGE_OPTIONAL_CLOSE}")
            } else {
                text
            }
        };
        let usage = label(node, optional);
        if access == NodeAccess::ExecuteOnly {
            return Some(usage);
        }
        let parent = if let Some(target) = access.redirect_target() {
            if target == node {
                return Some(format!("{usage}{ARG_SEPARATOR}..."));
            }
            if !self.tree.is_command_node(node) || !self.tree.is_command_node(target) {
                return Some(format!(
                    "{usage}{ARG_SEPARATOR}-> {}",
                    self.tree[target].usage_text()
                ));
            }
            target
        } else {
            node
        };

        // A redirect supplies the arguments. Only the original command can run without them.
        let child_optional = self.tree[node].command().is_some();
        let mut children = Vec::new();
        for &child in self.tree[parent].children_ref().values() {
            if self.node_access(child, source).is_visible() {
                let text = label(child, child_optional);
                if !children.contains(&text) {
                    children.push(text);
                }
            }
        }
        Some(match children.as_slice() {
            [] => usage,
            [child] => format!("{usage}{ARG_SEPARATOR}{child}"),
            _ => {
                let (open, close) = if child_optional {
                    (USAGE_OPTIONAL_OPEN, USAGE_OPTIONAL_CLOSE)
                } else {
                    (USAGE_REQUIRED_OPEN, USAGE_REQUIRED_CLOSE)
                };
                format!(
                    "{usage}{ARG_SEPARATOR}{open}{}{close}",
                    children.join(USAGE_OR)
                )
            }
        })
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
        assert_eq!(hits[0].load(Ordering::Relaxed), 0);
        dispatcher.handle_command(&source, "clear");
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
        dispatcher.register(command("direct", "").then(literal("local").executes(run)));
        dispatcher.disable_command("disabled");
        assert!(dispatcher.suggest("direct l", &source).is_empty());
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
    fn usage_and_completion_follow_one_redirect_per_token() {
        use crate::argument_builder::{command, literal};
        let mut dispatcher = CommandDispatcher::new();
        let source = DummySource::dummy();
        let first = command("first", "");
        let second = dispatcher.register(command("second", "").redirect(first.id()));
        dispatcher.register(first.redirect(second));
        dispatcher.register(
            command("first", "").then(literal("run").executes(|_: &CommandContext| Ok(1))),
        );
        let usage = dispatcher.get_all_permitted_commands_usage(&source);
        assert_eq!(usage["first"].1.as_ref(), "/first");
        assert_eq!(usage["second"].1.as_ref(), "/second run");
        assert!(dispatcher.execute_input("first run", &source).is_err());
        assert_eq!(dispatcher.execute_input("second run", &source), Ok(1));
        for suffix in ["", "r"] {
            assert!(
                dispatcher
                    .suggest(&format!("first {suffix}"), &source)
                    .is_empty()
            );
            assert_eq!(
                dispatcher.suggest(&format!("second {suffix}"), &source)[0].suggestion,
                "run"
            );
        }
    }

    #[test]
    fn removing_a_family_preserves_other_owners_and_redirects() {
        use super::{Arc, CommandScope, RegistrationError};
        let mut dispatcher = CommandDispatcher::<DummySource>::new();
        let scope_a = Arc::new(CommandScope::default());
        let scope_b = Arc::new(CommandScope::default());
        let command = |name| CommandArgumentBuilder::new(name, "").build();
        dispatcher.register(command("builtin"));
        assert_eq!(
            dispatcher.register_owned(&scope_a, command("builtin"), &[], None),
            Err(RegistrationError::Occupied("builtin".into()))
        );
        dispatcher
            .register_owned(&scope_a, command("//first"), &["x".into()], None)
            .unwrap();
        assert_eq!(
            dispatcher.register_owned(&scope_b, command("x"), &[], None),
            Err(RegistrationError::Occupied("x".into()))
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
        let global = dispatcher.tree.command_global_id("//first").unwrap();
        dispatcher
            .register_owned(
                &scope_b,
                CommandArgumentBuilder::new("dependent", "")
                    .redirect(global)
                    .build(),
                &[],
                None,
            )
            .unwrap();
        assert!(dispatcher.unregister_owned(&scope_a, "X"));
        for name in ["/first", "//first", "x", "dependent"] {
            assert!(!dispatcher.has_command(name));
        }
        assert_eq!(dispatcher.tree.resolve(global.into()), None);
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
    fn unloading_a_plugin_preserves_later_redirects_and_drops_old_children() {
        let mut dispatcher = CommandDispatcher::new();
        let executor: fn(&CommandContext) -> CommandExecutorResult = |_| Ok(0);
        let scope = Arc::new(super::CommandScope::new("plugin"));
        dispatcher
            .register_owned(
                &scope,
                command("old", "")
                    .then(literal("child").executes(executor))
                    .build(),
                &["alias".into()],
                None,
            )
            .unwrap();
        dispatcher.register_with_aliases(
            command("keep", "").then(literal("child").executes(executor)),
            &["redirect", "/other"],
        );
        assert!(dispatcher.unregister_owner(&scope));
        dispatcher.register(command("old", "").executes(executor));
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
        let scope = Arc::new(super::CommandScope::new("brush"));
        let plugin = || command("//paint", "").executes(slash).build();
        dispatcher
            .register_owned(&scope, plugin(), &["/p".into()], None)
            .unwrap();
        assert_eq!(dispatcher.try_handle_command(&source, "/paint"), Ok(2));
        let stale = dispatcher.clone();
        assert!(dispatcher.unregister_owner(&scope));
        for input in ["/paint", "//paint", "/p", "//p"] {
            assert!(stale.try_handle_command(&source, input).is_err());
            assert!(dispatcher.validate_command(&source, input).is_err());
            assert!(dispatcher.try_handle_command(&source, input).is_err());
        }
        assert_eq!(dispatcher.try_handle_command(&source, "paint"), Ok(1));
        dispatcher
            .register_owned(&scope, plugin(), &[], None)
            .unwrap();
        assert_eq!(dispatcher.try_handle_command(&source, "/paint"), Ok(2));
        assert!(dispatcher.unregister_owned(&scope, "/paint"));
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
