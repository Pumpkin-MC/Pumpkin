use crate::argument_types::argument_type::JavaClientArgumentType;
use crate::context::string_range::StringRange;
use crate::errors::command_syntax_error::CommandSyntaxError;
use crate::errors::error_types::LITERAL_INCORRECT;
use crate::node::detached::GlobalNodeId;
use crate::node::tree::ROOT_NODE_ID;
use crate::node::{
    ArgumentNodeMetadata, Command, CommandNodeMetadata, LiteralNodeMetadata, NodeMetadata,
    OwnedNodeData, RedirectModifier, Redirection, Requirements,
};
use crate::source::{CommandSource, DummySource};
use crate::string_reader::StringReader;
use pumpkin_protocol::java::client::play::SuggestionProviders;
use pumpkin_util::text::TextComponent;
use rustc_hash::FxHashMap;
use std::num::NonZero;

/// A one-based node index valid only in its tree snapshot.
///
/// Removing commands can renumber surviving nodes. Use [`GlobalNodeId`] across snapshots.
#[derive(Copy, Clone, PartialEq, Eq, Debug, Hash)]
pub struct NodeId(pub NonZero<usize>);

/// Represents the unique integral number
/// of the root node, with respect to a tree.
///
/// This is unit-sized as it is constant.
#[derive(Copy, Clone, PartialEq, Eq, Debug, Hash)]
pub struct RootNodeId;

/// Represents the unique integral number
/// of a specific literal node, with respect to a tree.
#[derive(Copy, Clone, PartialEq, Eq, Debug, Hash)]
pub struct LiteralNodeId(pub NonZero<usize>);

/// Represents the unique integral number
/// of a specific command node, with respect to a tree.
#[derive(Copy, Clone, PartialEq, Eq, Debug, Hash)]
pub struct CommandNodeId(pub NonZero<usize>);

/// Represents the unique integral number
/// of a specific argument node, with respect to a tree.
#[derive(Copy, Clone, PartialEq, Eq, Debug, Hash)]
pub struct ArgumentNodeId(pub NonZero<usize>);

impl From<RootNodeId> for NodeId {
    fn from(_id: RootNodeId) -> Self {
        ROOT_NODE_ID
    }
}

impl From<LiteralNodeId> for NodeId {
    fn from(id: LiteralNodeId) -> Self {
        Self(id.0)
    }
}

impl From<CommandNodeId> for NodeId {
    fn from(id: CommandNodeId) -> Self {
        Self(id.0)
    }
}

impl From<ArgumentNodeId> for NodeId {
    fn from(id: ArgumentNodeId) -> Self {
        Self(id.0)
    }
}

/// Represents a node which has been attached as the root of a `Tree`.
#[derive(Clone)]
pub struct RootAttachedNode<S: CommandSource = DummySource> {
    pub owned: OwnedNodeData<S>,
    pub children: FxHashMap<String, NodeId>,
}

impl<S: CommandSource> Default for RootAttachedNode<S> {
    fn default() -> Self {
        Self::new()
    }
}

impl<S: CommandSource> RootAttachedNode<S> {
    #[must_use]
    pub fn new() -> Self {
        Self {
            owned: OwnedNodeData::new(
                GlobalNodeId::new(),
                Requirements::new(),
                RedirectModifier::KeepSource,
                false,
                None,
            ),
            children: FxHashMap::default(),
        }
    }
}

/// Represents a literal, non-command node that has already been attached
/// to a `Tree`.
#[derive(Clone)]
pub struct LiteralAttachedNode<S: CommandSource = DummySource> {
    pub owned: OwnedNodeData<S>,
    pub children: FxHashMap<String, NodeId>,
    pub redirect: Option<Redirection>,
    pub meta: LiteralNodeMetadata<S>,
}

/// Represents a literal, command node that has already been attached
/// to a `Tree`.
#[derive(Clone)]
pub struct CommandAttachedNode<S: CommandSource = DummySource> {
    pub owned: OwnedNodeData<S>,
    pub children: FxHashMap<String, NodeId>,
    pub redirect: Option<Redirection>,
    pub meta: CommandNodeMetadata,
    pub(super) allow_slash_fallback: bool,
}

/// Represents a node that accepts a specific type of argument that has already been attached
/// to a `Tree`.
#[derive(Clone)]
pub struct ArgumentAttachedNode<S: CommandSource = DummySource> {
    pub owned: OwnedNodeData<S>,
    pub children: FxHashMap<String, NodeId>,
    pub redirect: Option<Redirection>,
    pub meta: ArgumentNodeMetadata<S>,
}

impl<S: CommandSource> ArgumentAttachedNode<S> {
    /// Returns the live parser declaration, or the original declaration after removal.
    #[must_use]
    pub fn client_parser(&self) -> JavaClientArgumentType {
        if self.owned.is_active() {
            self.meta.argument_type.client_side_parser()
        } else {
            self.meta.client_parser.clone()
        }
    }

    /// Returns the allowed values for a Bedrock enum while the parser is active.
    #[must_use]
    pub fn client_choices(&self) -> Option<&[String]> {
        if self.owned.is_active() {
            self.meta.argument_type.choices()
        } else {
            None
        }
    }

    /// Returns the client suggestion provider, or `None` after removal.
    #[must_use]
    pub fn client_suggestions(&self) -> Option<SuggestionProviders> {
        if !self.owned.is_active() {
            None
        } else if self.meta.has_suggestion_provider() {
            Some(SuggestionProviders::AskServer)
        } else {
            self.meta.argument_type.override_suggestion_providers()
        }
    }
}

/// Allows a way to store the kind of node
/// without any actual cloning of [`NodeMetadata`].
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum NodeClassification {
    Root,
    Literal,
    Command,
    Argument,
}

/// Represents a node not attached to a `Tree` yet.
#[derive(Clone)]
pub enum AttachedNode<S: CommandSource = DummySource> {
    Root(RootAttachedNode<S>),
    Literal(LiteralAttachedNode<S>),
    Command(CommandAttachedNode<S>),
    Argument(ArgumentAttachedNode<S>),
}

/// Returned when a literal could not be parsed.
pub struct CouldNotParseLiteral;

impl<S: CommandSource> AttachedNode<S> {
    /// Creates an [`AttachedNode`] from its properties allowing any [`NodeMetadata`].
    #[must_use]
    pub fn from_parts(
        owned: OwnedNodeData<S>,
        children: FxHashMap<String, NodeId>,
        redirect: Option<Redirection>,
        meta: NodeMetadata<S>,
    ) -> Self {
        match meta {
            NodeMetadata::Root => Self::Root(RootAttachedNode { owned, children }),
            NodeMetadata::Literal(meta) => Self::Literal(LiteralAttachedNode {
                owned,
                children,
                redirect,
                meta,
            }),
            NodeMetadata::Command(meta) => Self::Command(CommandAttachedNode {
                allow_slash_fallback: true,
                owned,
                children,
                redirect,
                meta,
            }),
            NodeMetadata::Argument(meta) => Self::Argument(ArgumentAttachedNode {
                owned,
                children,
                redirect,
                meta,
            }),
        }
    }

    /// Gets the classification of this node.
    /// This is a relatively cheap operation.
    #[must_use]
    pub const fn classification(&self) -> NodeClassification {
        match self {
            Self::Root(_) => NodeClassification::Root,
            Self::Literal(_) => NodeClassification::Literal,
            Self::Command(_) => NodeClassification::Command,
            Self::Argument(_) => NodeClassification::Argument,
        }
    }

    /// Gets the global ID from this node.
    #[must_use]
    pub const fn global_id(&self) -> GlobalNodeId {
        self.owned_node_data_ref().global_id
    }

    /// Gets a reference to the owned data of this node.
    #[must_use]
    pub const fn owned_node_data_ref(&self) -> &OwnedNodeData<S> {
        match self {
            Self::Root(node) => &node.owned,
            Self::Literal(node) => &node.owned,
            Self::Command(node) => &node.owned,
            Self::Argument(node) => &node.owned,
        }
    }

    /// Gets a mutable reference to the owned data of this node.
    pub const fn owned_node_data_mut_ref(&mut self) -> &mut OwnedNodeData<S> {
        match self {
            Self::Root(node) => &mut node.owned,
            Self::Literal(node) => &mut node.owned,
            Self::Command(node) => &mut node.owned,
            Self::Argument(node) => &mut node.owned,
        }
    }

    /// Gets a reference to the children IDs of this node.
    #[must_use]
    pub const fn children_ref(&self) -> &FxHashMap<String, NodeId> {
        match self {
            Self::Root(node) => &node.children,
            Self::Literal(node) => &node.children,
            Self::Command(node) => &node.children,
            Self::Argument(node) => &node.children,
        }
    }

    /// Gets a mutable reference to the children IDs of this node.
    pub const fn children_mut_ref(&mut self) -> &mut FxHashMap<String, NodeId> {
        match self {
            Self::Root(node) => &mut node.children,
            Self::Literal(node) => &mut node.children,
            Self::Command(node) => &mut node.children,
            Self::Argument(node) => &mut node.children,
        }
    }

    /// Gets the name of this node.
    #[must_use]
    pub fn name(&self) -> String {
        match self {
            Self::Root(_) => String::new(),
            Self::Literal(node) => node.meta.literal.to_string(),
            Self::Command(node) => node.meta.literal.to_string(),
            Self::Argument(node) => node.meta.name.to_string(),
        }
    }

    /// Gets the redirection of this node.
    #[must_use]
    pub const fn redirect(&self) -> Option<Redirection> {
        match self {
            Self::Root(_) => None,
            Self::Literal(node) => node.redirect,
            Self::Command(node) => node.redirect,
            Self::Argument(node) => node.redirect,
        }
    }

    /// Gets an [`Option`] of a mutable reference to the redirection of this node.
    pub const fn redirect_mut_ref(&mut self) -> Option<&mut Redirection> {
        match self {
            Self::Root(_) => None,
            Self::Literal(node) => node.redirect.as_mut(),
            Self::Command(node) => node.redirect.as_mut(),
            Self::Argument(node) => node.redirect.as_mut(),
        }
    }

    /// Sets the redirection of this node.
    pub const fn set_redirect(&mut self, redirect: Option<Redirection>) {
        match self {
            Self::Root(_) => {}
            Self::Literal(node) => node.redirect = redirect,
            Self::Command(node) => node.redirect = redirect,
            Self::Argument(node) => node.redirect = redirect,
        }
    }

    /// Gets all the requirements required for this node to be run.
    #[must_use]
    pub const fn requirements(&self) -> &Requirements<S> {
        &self.owned_node_data_ref().requirements
    }

    /// Overrides all the requirements for this node to be run to a value.
    pub fn set_requirement(&mut self, requirements: Requirements<S>) {
        self.owned_node_data_mut_ref().requirements = requirements;
    }

    /// Gets the modifier for this node to be run.
    #[must_use]
    pub const fn modifier(&self) -> &RedirectModifier<S> {
        &self.owned_node_data_ref().modifier
    }

    /// Sets the modifier for this node to a value.
    pub fn set_modifier(&mut self, modifier: RedirectModifier<S>) {
        self.owned_node_data_mut_ref().modifier = modifier;
    }

    /// Whether this node forks `CommandSources` or not.
    #[must_use]
    pub const fn forks(&self) -> bool {
        self.owned_node_data_ref().forks
    }

    /// Sets whether this node forks `CommandSources` or not.
    pub const fn set_forks(&mut self, forks: bool) {
        self.owned_node_data_mut_ref().forks = forks;
    }

    /// Gets the executable command for this node.
    #[must_use]
    pub fn command(&self) -> &Option<Command<S>> {
        &self.owned_node_data_ref().command
    }

    /// Sets the executable command for this node.
    pub fn set_command(&mut self, command: Option<Command<S>>) {
        self.owned_node_data_mut_ref().command = command;
    }

    /// Get the usage text of this node.
    #[must_use]
    pub fn usage_text(&self) -> String {
        match self {
            Self::Root(_) => String::new(),
            Self::Literal(node) => node.meta.literal.to_string(),
            Self::Command(node) => node.meta.literal.to_string(),
            Self::Argument(node) => format!("<{}>", node.meta.name),
        }
    }

    /// Checks if the given input is valid for this node.
    #[must_use]
    pub fn is_valid_input(&self, input: &str) -> bool {
        match self {
            Self::Root(_) => false,
            Self::Literal(node) => {
                let mut reader = StringReader::new(input);
                Self::parse_literal(&mut reader, &node.meta.literal).is_ok()
            }
            Self::Command(node) => {
                let mut reader = StringReader::new(input);
                Self::parse_literal(&mut reader, &node.meta.literal).is_ok()
            }
            Self::Argument(node) => {
                let mut reader = StringReader::new(input);
                if !node.owned.is_active() {
                    return false;
                }
                let parsed = node.meta.argument_type.parse(&mut reader);
                parsed.is_ok() && matches!(reader.peek(), Some(' ') | None)
            }
        }
    }

    /// Parses the given input for this node.
    /// Prefer using a `CommandDispatcher` over this function directly.
    pub fn parse(
        &self,
        reader: &mut StringReader,
        literal: &str,
    ) -> Result<StringRange, CommandSyntaxError> {
        let start = reader.cursor();
        Self::parse_literal(reader, literal).map_or_else(
            |_| Err(LITERAL_INCORRECT.create(reader, TextComponent::text(literal.to_string()))),
            |end| Ok(StringRange::between(start, end)),
        )
    }

    /// Internal function to parse a literal. Used by `Tree`.
    pub fn parse_literal(
        reader: &mut StringReader,
        literal: &str,
    ) -> Result<usize, CouldNotParseLiteral> {
        let start = reader.cursor();
        let len = literal.len();
        if reader.can_read_bytes(len) {
            let end = start + len;
            if &reader.string()[start..end] == literal {
                reader.set_cursor(end);
                if matches!(reader.peek(), Some(' ') | None) {
                    return Ok(end);
                }
                reader.set_cursor(start);
            }
        }
        Err(CouldNotParseLiteral)
    }

    /// Gets examples accepted by this node.
    #[must_use]
    pub fn examples(&self) -> Vec<String> {
        match self {
            Self::Literal(node) => vec![node.meta.literal.to_string()],
            Self::Command(node) => vec![node.meta.literal.to_string()],
            Self::Argument(node) if node.owned.is_active() => node.meta.argument_type.examples(),
            Self::Root(_) | Self::Argument(_) => Vec::new(),
        }
    }
}
