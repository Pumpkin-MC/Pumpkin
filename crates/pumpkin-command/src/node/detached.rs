use crate::argument_types::argument_type::AnyArgumentType;
use crate::node::{
    ArgumentNodeMetadata, Command, CommandNodeMetadata, LiteralNodeMetadata, NodeMetadata,
    OwnedNodeData, RedirectModifier, Redirection, Requirements,
};
use crate::source::{CommandSource, DummySource};
use crate::suggestion::provider::SuggestionProvider;
use rustc_hash::FxHashMap;
use std::borrow::Cow;
use std::num::NonZero;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_DETACHED_NODE_ID: AtomicU64 = AtomicU64::new(1);

/// Represents a **global** integral number of
/// any type of node which is unique at runtime.
///
/// This is important for nodes not bound to a
/// tree.
#[derive(Copy, Clone, Hash, PartialEq, Eq, Debug)]
pub struct GlobalNodeId(pub NonZero<u64>);

impl GlobalNodeId {
    /// Generates an ID that is guaranteed
    /// to be unique at runtime, by using atomics.
    pub fn new() -> Self {
        Self(
            NonZero::new(NEXT_DETACHED_NODE_ID.fetch_add(1, Ordering::Relaxed))
                .expect("expected a non-zero id"),
        )
    }
}

impl Default for GlobalNodeId {
    fn default() -> Self {
        Self::new()
    }
}

/// Represents a literal, non-command node that has not been attached
/// to a tree yet.
///
/// If you want to start a command with this node, use [`CommandDetachedNode`] instead.
///
/// To be of any utility, this must be attached to a tree later.
#[derive(Clone)]
pub struct LiteralDetachedNode<S: CommandSource = DummySource> {
    pub owned: OwnedNodeData<S>,
    pub children: FxHashMap<String, DetachedNode<S>>,
    pub redirect: Option<Redirection>,
    pub meta: LiteralNodeMetadata<S>,
}

impl<S: CommandSource> LiteralDetachedNode<S> {
    /// Creates a detached literal node from its properties,
    /// without any children.
    ///
    /// # Note
    /// Prefer using the [`literal`](crate::argument_builder::literal) function over this one.
    pub fn new(
        global_id: GlobalNodeId,
        literal: impl Into<Cow<'static, str>>,
        command: Option<Command<S>>,
        requirements: Requirements<S>,
        redirect: Option<Redirection>,
        modifier: RedirectModifier<S>,
        forks: bool,
    ) -> Self {
        Self {
            owned: OwnedNodeData {
                global_id,
                requirements,
                modifier,
                forks,
                command,
            },
            children: FxHashMap::default(),
            redirect,
            meta: LiteralNodeMetadata::new(literal),
        }
    }
}

/// Represents a literal, command node that has not been attached
/// to a tree yet.
///
/// If you don't want to start a command with this node, use [`LiteralDetachedNode`] instead.
///
/// To be of any utility, this must be attached to a tree later.
#[derive(Clone)]
pub struct CommandDetachedNode<S: CommandSource = DummySource> {
    pub owned: OwnedNodeData<S>,
    pub children: FxHashMap<String, DetachedNode<S>>,
    pub redirect: Option<Redirection>,
    pub meta: CommandNodeMetadata,
}

impl<S: CommandSource> CommandDetachedNode<S> {
    /// Creates a detached literal node from its properties,
    /// without any children.
    ///
    /// # Note
    /// Prefer using the [`command`](crate::argument_builder::command) function over this one.
    #[expect(clippy::too_many_arguments)]
    pub fn new(
        global_id: GlobalNodeId,
        literal: impl Into<Cow<'static, str>>,
        description: impl Into<Cow<'static, str>>,
        command: Option<Command<S>>,
        requirements: Requirements<S>,
        redirect: Option<Redirection>,
        modifier: RedirectModifier<S>,
        forks: bool,
    ) -> Self {
        Self {
            owned: OwnedNodeData {
                global_id,
                requirements,
                modifier,
                forks,
                command,
            },
            children: FxHashMap::default(),
            redirect,
            meta: CommandNodeMetadata::new(literal, description),
        }
    }
}

/// Represents a node that accepts a specific type of argument.
///
/// To be of any utility, this must be attached to a tree later.
#[derive(Clone)]
pub struct ArgumentDetachedNode<S: CommandSource = DummySource> {
    pub owned: OwnedNodeData<S>,
    pub children: FxHashMap<String, DetachedNode<S>>,
    pub redirect: Option<Redirection>,
    pub meta: ArgumentNodeMetadata<S>,
}

impl<S: CommandSource> ArgumentDetachedNode<S> {
    /// Creates a detached argument node from its properties,
    /// without any children.
    ///
    /// # Note
    /// Prefer using the [`argument`](crate::argument_builder::argument) function over this one.
    #[expect(clippy::too_many_arguments)]
    pub fn new(
        global_id: GlobalNodeId,
        name: impl Into<Cow<'static, str>>,
        argument_type: Arc<dyn AnyArgumentType<S>>,
        command: Option<Command<S>>,
        requirements: Requirements<S>,
        redirect: Option<Redirection>,
        modifier: RedirectModifier<S>,
        forks: bool,
        suggestion_provider: Option<Arc<dyn SuggestionProvider<S>>>,
    ) -> Self {
        Self {
            owned: OwnedNodeData {
                global_id,
                requirements,
                modifier,
                forks,
                command,
            },
            children: FxHashMap::default(),
            redirect,
            meta: ArgumentNodeMetadata::new(name, argument_type, suggestion_provider),
        }
    }
}

/// Represents a node not attached to a `Tree` yet.
#[derive(Clone)]
pub enum DetachedNode<S: CommandSource = DummySource> {
    Literal(LiteralDetachedNode<S>),
    Command(CommandDetachedNode<S>),
    Argument(ArgumentDetachedNode<S>),
}

/// Represents a [`DetachedNode`] that has been irreversibly
/// decomposed into its elements so that it can be recast
/// into a new `AttachedNode`.
pub struct DecomposedNode<S: CommandSource = DummySource> {
    pub owned: OwnedNodeData<S>,
    pub children: FxHashMap<String, DetachedNode<S>>,
    pub redirect: Option<Redirection>,
    pub meta: NodeMetadata<S>,
}

impl<S: CommandSource> From<LiteralDetachedNode<S>> for DetachedNode<S> {
    fn from(node: LiteralDetachedNode<S>) -> Self {
        Self::Literal(node)
    }
}

impl<S: CommandSource> From<CommandDetachedNode<S>> for DetachedNode<S> {
    fn from(node: CommandDetachedNode<S>) -> Self {
        Self::Command(node)
    }
}

impl<S: CommandSource> From<ArgumentDetachedNode<S>> for DetachedNode<S> {
    fn from(node: ArgumentDetachedNode<S>) -> Self {
        Self::Argument(node)
    }
}

impl<S: CommandSource> DetachedNode<S> {
    /// Irreversibly decomposes this [`DetachedNode`] into its constituent elements.
    /// This allows it to then be recast into a new `AttachedNode`.
    #[must_use]
    pub fn decompose(self) -> DecomposedNode<S> {
        match self {
            Self::Literal(node) => DecomposedNode {
                owned: node.owned,
                children: node.children,
                redirect: node.redirect,
                meta: NodeMetadata::Literal(node.meta),
            },
            Self::Command(node) => DecomposedNode {
                owned: node.owned,
                children: node.children,
                redirect: node.redirect,
                meta: NodeMetadata::Command(node.meta),
            },
            Self::Argument(node) => DecomposedNode {
                owned: node.owned,
                children: node.children,
                redirect: node.redirect,
                meta: NodeMetadata::Argument(node.meta),
            },
        }
    }

    #[must_use]
    pub fn name(&self) -> String {
        match self {
            Self::Literal(node) => node.meta.literal.to_string(),
            Self::Command(node) => node.meta.literal.to_string(),
            Self::Argument(node) => node.meta.name.to_string(),
        }
    }
}
