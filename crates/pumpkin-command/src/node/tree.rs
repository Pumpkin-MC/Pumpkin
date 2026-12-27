use crate::context::command_context::{CommandContextBuilder, ParsedArgument};
use crate::context::string_range::StringRange;
use crate::errors::command_syntax_error::CommandSyntaxError;
use crate::errors::error_types::LITERAL_INCORRECT;
use crate::node::Redirection;
use crate::node::attached::{
    ArgumentAttachedNode, ArgumentNodeId, AttachedNode, CommandAttachedNode, CommandNodeId,
    LiteralAttachedNode, LiteralNodeId, NodeClassification, NodeId, RootAttachedNode,
};
use crate::node::detached::{CommandDetachedNode, DetachedNode, GlobalNodeId};
use crate::source::{CommandSource, DummySource};
use crate::string_reader::StringReader;
use pumpkin_util::text::TextComponent;
use rustc_hash::{FxBuildHasher, FxHashMap, FxHashSet};
use std::num::NonZero;
use std::ops::{Index, IndexMut};
use std::sync::Arc;

/// The constant local ID occupied by the root node.
pub const ROOT_NODE_ID: NodeId = NodeId(NonZero::new(1).expect("1 is non-zero"));

/// A consumer which takes ambiguity of input (when two or more nodes are satisfied)
pub trait AmbiguityConsumer<S: CommandSource = DummySource> {
    fn ambiguous(
        &mut self,
        tree: &Tree<S>,
        parent: NodeId,
        child: NodeId,
        sibling: NodeId,
        inputs: Vec<String>,
    );
}

/// Allows a way to store the kind of node
/// along with its ID.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum NodeIdClassification {
    Root,
    Literal(LiteralNodeId),
    Command(CommandNodeId),
    Argument(ArgumentNodeId),
}

#[derive(Clone)]
struct CommandEntry {
    id: CommandNodeId,
    allow_slash_fallback: bool,
}

/// Represents an entire tree of nodes.
/// It all starts from the root node, which arise
/// to children nodes, which arise to their children,
/// and so on.
///
/// This allows redirection and forking
/// between two nodes, even if from different commands.
///
/// This tree can be indexed like an array but with [`NodeId`].
///
/// # Hierarchy
/// This tree can have four different types of nodes, which are the following:
///
/// - **Root**:
///   Does not have a parent. Exactly one instance of this type of node
///   exists per [`Tree`]. Always identifiable by [`ROOT_NODE_ID`] (= 1).
///   Only command nodes can be the children of this node.
///
///   **In any `Tree`**, the root node always has the ID of 1.
///
///   **Violating this constraint is a logic error** and breaks the assumptions
///   made in this structure's functionality and that of outside as well.
///
///   In other words, a non-root node CANNOT HAVE an ID of 1!
///
/// - **Command**:
///   Its parent must be the root node, and specifies the start of a
///   command definition.
///
/// - **Literal**:
///   Accepts a particular constant word.
///
/// - **Argument**:
///   Parses and accepts a specific type of value. This is very dynamic.
#[derive(Clone)]
pub struct Tree<S: CommandSource = DummySource> {
    /// All the nodes stored in this tree.
    ///
    /// In this vector, indices starting at 0 indicates the first node (ID = 1),
    /// 1 indicates the second node (ID = 2) and so on.
    nodes: Vec<AttachedNode<S>>,

    /// Keys linking [`GlobalNodeId`] to the [`NodeId`] for this tree.
    /// Useful for redirecting.
    ids_map: FxHashMap<GlobalNodeId, NodeId>,

    /// Cached mappings for each command.
    command_node_mappings: FxHashMap<String, CommandEntry>,
}

impl<S: CommandSource> Default for Tree<S> {
    fn default() -> Self {
        Self::new()
    }
}

impl<S: CommandSource> Tree<S> {
    /// Constructs a new tree, containing a new root node without children.
    #[must_use]
    pub fn new() -> Self {
        let node = RootAttachedNode::new();
        let mut ids_map = FxHashMap::default();
        ids_map.insert(node.owned.global_id, ROOT_NODE_ID);
        Self {
            nodes: vec![AttachedNode::Root(node)],
            ids_map,
            command_node_mappings: FxHashMap::default(),
        }
    }

    /// Returns the number of nodes in this tree.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.nodes.len()
    }

    /// Returns `true` if the tree has no nodes.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// Allocates a new [`NodeId`] by creating a new unique one.
    const fn alloc(&self) -> NodeId {
        NodeId(NonZero::new(self.nodes.len() + 1).expect("expected a non-zero id"))
    }

    /// Helper to attach a given [`AttachedNode`], returning
    /// its [`NodeId`].
    fn add(&mut self, node: AttachedNode<S>) -> NodeId {
        let global_id = node.global_id();
        let local_id = self.alloc();

        // Update state variables.
        self.nodes.push(node);
        self.ids_map.insert(global_id, local_id);

        local_id
    }

    /// Helper to attach a [`DetachedNode`] irreversibly
    /// into this [`Tree`], returning the ID of the now attached
    /// node.
    fn attach(&mut self, node: DetachedNode<S>) -> NodeId {
        // First, we decompose this node.
        let node = node.decompose();

        // Add its children to this tree.
        let mut children = FxHashMap::with_capacity_and_hasher(node.children.len(), FxBuildHasher);
        for (child_name, child) in node.children {
            let child_id = self.attach(child);
            children.insert(child_name, child_id);
        }

        // Now create the node to be 'attached'.
        let node = AttachedNode::from_parts(node.owned, children, node.redirect, node.meta);

        self.add(node)
    }

    /// Gets the size of this [`Tree`], which is the number of nodes this tree contains.
    #[must_use]
    pub const fn size(&self) -> usize {
        self.nodes.len()
    }

    /// Gets the size of this [`Tree`], which is the number of nodes this tree contains.
    #[must_use]
    pub fn size_nonzero(&self) -> NonZero<usize> {
        self.nodes
            .len()
            .try_into()
            .expect("Expected non-zero size, but Tree was somehow zero-sized")
    }

    /// Adds a [`CommandDetachedNode`] to the root node of this tree.
    pub fn add_child_to_root(&mut self, node: impl Into<CommandDetachedNode<S>>) -> CommandNodeId {
        // First, attach the node to this tree.
        let node = node.into();
        let name = node.meta.literal.to_string();
        let node = self.attach(node.into());
        let node = self.add_attached_child(ROOT_NODE_ID, node);

        // This is safe as the node ID now points to a `CommandAttachedNode`.
        let node = CommandNodeId(node.0);

        self.command_node_mappings.insert(
            name,
            CommandEntry {
                id: node,
                allow_slash_fallback: true,
            },
        );
        node
    }

    /// Adds a child to a given node.
    ///
    /// # Panics
    ///
    /// Panics if the node to be added to a non-root node is a [`CommandDetachedNode`].
    ///
    /// Essentially, this means that a [`CommandDetachedNode`] must have the root node
    /// of the tree *as its parent*, to be attached to the tree.
    pub fn add_child(&mut self, parent: NodeId, node: impl Into<DetachedNode<S>>) -> NodeId {
        let node = node.into();
        assert!(
            parent == ROOT_NODE_ID || !matches!(node, DetachedNode::Command(_)),
            "Cannot add a CommandDetachedNode as a child of a non-root node"
        );

        // First, attach the node to this tree.
        let node = self.attach(node);
        self.add_attached_child(parent, node)
    }

    /// Adds an already-attached child to a given node.
    ///
    /// # Panics
    ///
    /// Panics if the node to be added to a non-root node is a [`CommandAttachedNode`],
    /// or if the node to be added to a node is a [`RootAttachedNode`],
    ///
    /// Essentially, this means that a [`CommandAttachedNode`] must have the root node
    /// of the tree *as its parent*, and [`RootAttachedNode`] cannot have a parent.
    fn add_attached_child(&mut self, parent: NodeId, node: NodeId) -> NodeId {
        assert!(
            parent == ROOT_NODE_ID || self[node].classification() != NodeClassification::Command,
            "Cannot add a CommandAttachedNode as a child of a non-root node"
        );

        let node_name = self[node].name();

        let child = self[parent].children_ref().get(&node_name);
        if let Some(child) = child {
            let node_command = self[node].command().clone();
            let node_children: Vec<NodeId> = self[node].children_ref().values().copied().collect();

            let child = *child;
            // Merge onto the child.
            if let Some(command) = node_command {
                self[child].set_command(Some(command));
            }
            for grandchild in node_children {
                self.add_attached_child(child, grandchild);
            }
            child
        } else {
            self[parent].children_mut_ref().insert(node_name, node);
            node
        }
    }

    /// Drops command subtrees and redirects into them. Reindex only the new
    /// snapshot, so dispatches still holding the previous tree can finish.
    pub(super) fn remove_commands(&mut self, commands: impl IntoIterator<Item = CommandNodeId>) {
        let mut pending: Vec<_> = commands.into_iter().map(NodeId::from).collect();
        if pending.is_empty() {
            return;
        }
        let mut redirects: FxHashMap<NodeId, Vec<NodeId>> = FxHashMap::default();
        let ids = || (1..).filter_map(NonZero::new).map(NodeId);
        for (id, node) in ids().zip(&self.nodes) {
            if let Some(target) = node.redirect().and_then(|redirect| self.resolve(redirect)) {
                redirects.entry(target).or_default().push(id);
            }
        }
        let mut removed = FxHashSet::default();
        while let Some(id) = pending.pop() {
            if removed.insert(id) {
                pending.extend(self[id].children_ref().values().copied());
                if let Some(links) = redirects.remove(&id) {
                    pending.extend(links);
                }
            }
        }
        let mut remap = FxHashMap::default();
        let old = std::mem::take(&mut self.nodes);
        for (id, node) in ids().zip(old) {
            if !removed.contains(&id) {
                remap.insert(id, self.alloc());
                self.nodes.push(node);
            } else if let AttachedNode::Command(command) = node
                && let Some(bare) = command.meta.literal.strip_prefix('/')
                && let Some(entry) = self.command_node_mappings.get_mut(bare)
            {
                // Removing /foo must not reroute its callers to a surviving foo.
                entry.allow_slash_fallback = false;
            }
        }
        let remap_id = |id: &mut NodeId| {
            let Some(new) = remap.get(id) else {
                return false;
            };
            *id = *new;
            true
        };
        for node in &mut self.nodes {
            node.children_mut_ref().retain(|_, id| remap_id(id));
            if let Some(Redirection::Local(id)) = node.redirect_mut_ref() {
                remap_id(id);
            }
        }
        self.ids_map.retain(|_, id| remap_id(id));
        self.command_node_mappings.retain(|_, entry| {
            let Some(new) = remap.get(&NodeId::from(entry.id)) else {
                return false;
            };
            entry.id = CommandNodeId(new.0);
            true
        });
    }

    /// Gets the children of a given node in the tree.
    #[must_use]
    pub fn get_children(&self, node: NodeId) -> Vec<NodeId> {
        self[node].children_ref().values().copied().collect()
    }

    /// Gets the children of the root node in the tree.
    #[must_use]
    pub fn get_root_children(&self) -> Vec<CommandNodeId> {
        self[ROOT_NODE_ID]
            .children_ref()
            .values()
            .copied()
            // This should be fine as all children of the
            // root node are Command Nodes.
            .map(|id| CommandNodeId(id.0))
            .collect()
    }

    /// Returns whether the given node is able to be used by a given source.
    #[must_use]
    pub fn can_use(&self, node: NodeId, source: &S) -> bool {
        self[node].requirements().evaluate(source)
    }

    /// Finds ambiguities of input and gives them to the [`AmbiguityConsumer`].
    pub fn find_ambiguities(&self, node: NodeId, consumer: &mut impl AmbiguityConsumer<S>) {
        let mut matches: FxHashSet<String> = FxHashSet::default();

        for child in self.get_children(node) {
            for sibling in self.get_children(node) {
                if child == sibling {
                    continue;
                }
                for input in self[child].examples() {
                    if self[sibling].is_valid_input(&input) {
                        matches.insert(input);
                    }
                }

                if !matches.is_empty() {
                    consumer.ambiguous(self, node, child, sibling, matches.drain().collect());
                }
            }

            self.find_ambiguities(child, consumer);
        }
    }

    /// Classifies a given node to a typed ID.
    #[must_use]
    pub fn classify_id(&self, node: NodeId) -> NodeIdClassification {
        match self[node].classification() {
            NodeClassification::Root => NodeIdClassification::Root,
            NodeClassification::Literal => NodeIdClassification::Literal(LiteralNodeId(node.0)),
            NodeClassification::Command => NodeIdClassification::Command(CommandNodeId(node.0)),
            NodeClassification::Argument => NodeIdClassification::Argument(ArgumentNodeId(node.0)),
        }
    }

    /// Returns whether the given ID points to a command node.
    #[must_use]
    pub fn is_command_node(&self, node: NodeId) -> bool {
        matches!(self[node].classification(), NodeClassification::Command)
    }

    #[must_use]
    pub fn get_relevant_nodes(&self, reader: &mut StringReader, node: NodeId) -> Vec<NodeId> {
        let children = self.get_children(node);
        let mut literals = Vec::new();
        let mut commands = Vec::new();
        let mut arguments = Vec::new();
        for child in children {
            let id = self.classify_id(child);
            match id {
                NodeIdClassification::Root => {}
                NodeIdClassification::Literal(literal) => literals.push(literal),
                NodeIdClassification::Command(command) => commands.push(command),
                NodeIdClassification::Argument(arg) => arguments.push(arg),
            }
        }

        // Priority order:
        // 1. Commands > Literals
        // 2. Arguments

        if !literals.is_empty() || !commands.is_empty() {
            let cursor = reader.cursor();
            while !matches!(reader.peek(), None | Some(' ')) {
                reader.skip();
            }
            let new_cursor = reader.cursor();
            reader.set_cursor(cursor);
            let text = &reader.string()[cursor..new_cursor];

            for command in commands {
                if self[command].meta.literal == text {
                    return vec![command.into()];
                }
            }
            for literal in literals {
                if self[literal].meta.literal == text {
                    return vec![literal.into()];
                }
            }
        }

        arguments.into_iter().map(ArgumentNodeId::into).collect()
    }

    /// Parses the given node, returning an error on failure.
    pub fn parse<'a>(
        &self,
        node_id: NodeId,
        reader: &'a mut StringReader<'_>,
        command_context_builder: &'a mut CommandContextBuilder<'_, S>,
    ) -> Result<(), CommandSyntaxError> {
        match &self[node_id] {
            AttachedNode::Root(_) => {}
            AttachedNode::Literal(node) => {
                let start = reader.cursor();
                let Ok(end) = AttachedNode::<S>::parse_literal(reader, &node.meta.literal) else {
                    return Err(LITERAL_INCORRECT
                        .create(reader, TextComponent::text(node.meta.literal.to_string())));
                };
                command_context_builder.with_node(node_id, StringRange::between(start, end));
            }
            AttachedNode::Command(node) => {
                let start = reader.cursor();
                let Ok(end) = AttachedNode::<S>::parse_literal(reader, &node.meta.literal) else {
                    return Err(LITERAL_INCORRECT
                        .create(reader, TextComponent::text(node.meta.literal.to_string())));
                };
                command_context_builder.with_node(node_id, StringRange::between(start, end));
            }
            AttachedNode::Argument(node) => {
                let start = reader.cursor();
                let result = node
                    .meta
                    .argument_type
                    .parse_with_source(reader, &command_context_builder.source)?;
                let range = StringRange::between(start, reader.cursor());
                let parsed = ParsedArgument::new(range, result);
                command_context_builder.with_argument(node.meta.name.to_string(), Arc::new(parsed));
                command_context_builder.with_node(node_id, range);
            }
        }
        Ok(())
    }

    /// Resolves the given redirection with respect to this tree, which is the node from
    /// which redirection takes place.
    ///
    /// Returns [`Some`] if the node required could be found, and
    /// returns [`None`] otherwise.
    #[must_use]
    pub fn resolve(&self, redirect: Redirection) -> Option<NodeId> {
        match redirect {
            Redirection::Root => Some(ROOT_NODE_ID),
            Redirection::Global(id) => self.ids_map.get(&id).copied(),
            Redirection::Local(id) => (id.0 <= self.size_nonzero()).then_some(id),
        }
    }

    /// Gets the command node by ID, given its literal.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<CommandNodeId> {
        self.command_node_mappings.get(name).map(|entry| entry.id)
    }

    pub(super) fn allows_slash_fallback(&self, name: &str) -> bool {
        self.command_node_mappings
            .get(name)
            .is_none_or(|entry| entry.allow_slash_fallback)
    }

    /// Returns an iterator to all the nodes of this tree.
    pub fn iter(&self) -> std::slice::Iter<'_, AttachedNode<S>> {
        self.nodes.iter()
    }
}

impl<S: CommandSource> Index<NodeId> for Tree<S> {
    type Output = AttachedNode<S>;

    fn index(&self, index: NodeId) -> &Self::Output {
        &self.nodes[index.0.get() - 1]
    }
}

impl<S: CommandSource> IndexMut<NodeId> for Tree<S> {
    fn index_mut(&mut self, index: NodeId) -> &mut Self::Output {
        &mut self.nodes[index.0.get() - 1]
    }
}

/// Macro helper to create [`Index`] and [`IndexMut`] for [`Tree`] with typed IDs.
macro_rules! impl_index_index_mut {
    ($node_id: ident -> AttachedNode::$attached_node_enum: ident($attached_node: ident)) => {
        impl<S: CommandSource> Index<$node_id> for Tree<S> {
            type Output = $attached_node<S>;

            fn index(&self, index: $node_id) -> &Self::Output {
                if let AttachedNode::$attached_node_enum(node) = &self.nodes[index.0.get() - 1] {
                    node
                } else {
                    unreachable!(
                        "Node should have been AttachedNode::{}",
                        stringify!($attached_node_enum)
                    )
                }
            }
        }

        impl<S: CommandSource> IndexMut<$node_id> for Tree<S> {
            fn index_mut(&mut self, index: $node_id) -> &mut Self::Output {
                if let AttachedNode::$attached_node_enum(node) = &mut self.nodes[index.0.get() - 1]
                {
                    node
                } else {
                    unreachable!(
                        "Node should have been AttachedNode::{}",
                        stringify!($attached_node_enum)
                    )
                }
            }
        }
    };
}

impl_index_index_mut!(LiteralNodeId -> AttachedNode::Literal(LiteralAttachedNode));
impl_index_index_mut!(CommandNodeId -> AttachedNode::Command(CommandAttachedNode));
impl_index_index_mut!(ArgumentNodeId -> AttachedNode::Argument(ArgumentAttachedNode));

impl<'a, S: CommandSource> IntoIterator for &'a Tree<S> {
    type Item = &'a AttachedNode<S>;
    type IntoIter = std::slice::Iter<'a, AttachedNode<S>>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

#[cfg(test)]
mod test {
    use crate::argument_builder::{
        ArgumentBuilder, CommandArgumentBuilder, LiteralArgumentBuilder, RequiredArgumentBuilder,
    };
    use crate::argument_types::core::string::StringArgumentType;
    use crate::node::attached::NodeId;
    use crate::node::tree::{AmbiguityConsumer, Tree};
    use crate::source::DummySource;

    #[test]
    fn adding_nodes() {
        // New tree (containing only one root node)
        let mut tree = Tree::<DummySource>::new();
        assert_eq!(tree.size(), 1);

        // Adding one node.
        tree.add_child_to_root(CommandArgumentBuilder::new("foo", "A test command"));
        assert_eq!(tree.size(), 2);

        // Adding a node with children.
        tree.add_child_to_root(
            // Each subcommand is a child.
            CommandArgumentBuilder::new("bar", "Another test command")
                .then(LiteralArgumentBuilder::new("baz"))
                .then(LiteralArgumentBuilder::new("qux")),
        );
        assert_eq!(tree.size(), 5);
    }

    #[test]
    fn adding_children_to_attached_node() {
        let mut tree = Tree::<DummySource>::new();

        let parent: NodeId = tree
            .add_child_to_root(CommandArgumentBuilder::new("foo", "A test command"))
            .into();

        tree.add_child(parent, LiteralArgumentBuilder::new("baz"));
        tree.add_child(parent, LiteralArgumentBuilder::new("qux"));

        assert_eq!(tree.size(), 4);
        assert_eq!(tree.get_children(parent).len(), 2);
    }

    #[test]
    #[should_panic = "Cannot add a CommandDetachedNode as a child of a non-root node"]
    fn adding_command_node_to_non_root_node() {
        let mut tree = Tree::<DummySource>::new();

        let parent: NodeId = tree
            .add_child_to_root(CommandArgumentBuilder::new("foo", "A test command"))
            .into();

        tree.add_child(
            parent,
            CommandArgumentBuilder::new("bar", "Another test command"),
        );
    }

    #[test]
    fn finding_ambiguities() {
        struct Consumer {
            inputs_received: usize,
            expected_parent: NodeId,
            expected_sibling: NodeId,
        }

        impl AmbiguityConsumer for Consumer {
            fn ambiguous(
                &mut self,
                _tree: &Tree,
                parent: NodeId,
                _child: NodeId,
                sibling: NodeId,
                inputs: Vec<String>,
            ) {
                self.inputs_received += inputs.len();

                assert_eq!(self.expected_parent, parent);
                assert_eq!(self.expected_sibling, sibling);
            }
        }

        let mut tree = Tree::new();

        let parent: NodeId = tree
            .add_child_to_root(CommandArgumentBuilder::new("foo", "A test command"))
            .into();

        tree.add_child(parent, LiteralArgumentBuilder::new("hello"));
        tree.add_child(parent, LiteralArgumentBuilder::new("bye"));
        let sibling = tree.add_child(
            parent,
            RequiredArgumentBuilder::new("string", StringArgumentType::SingleWord),
        );

        let mut consumer = Consumer {
            inputs_received: 0,
            expected_parent: parent,
            expected_sibling: sibling,
        };
        tree.find_ambiguities(parent, &mut consumer);

        assert_eq!(consumer.inputs_received, 2);
    }
}
