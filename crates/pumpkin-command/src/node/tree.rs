use super::registration::{CommandFamily, CommandScope, Registration, RegistrationError};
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
    // Only aliases created at registration belong to the family. An arbitrary
    // root redirect can have its own owner, permissions and executor.
    pub(super) aliases: FxHashMap<Arc<str>, Arc<str>>,
    pub(super) owners: FxHashMap<Arc<str>, CommandFamily>,
    nodes: Vec<AttachedNode<S>>,

    /// Keys linking [`GlobalNodeId`] to the [`NodeId`] for this tree.
    /// Useful for redirecting.
    ids_map: FxHashMap<GlobalNodeId, NodeId>,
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
            aliases: FxHashMap::default(),
            owners: FxHashMap::default(),
            nodes: vec![AttachedNode::Root(node)],
            ids_map,
        }
    }

    pub(super) fn is_standalone(&self) -> bool {
        self.owners.is_empty()
            && self
                .nodes
                .iter()
                .all(|node| node.owned_node_data_ref().registration.is_none())
    }

    fn active_redirect(&self, id: NodeId) -> Option<Redirection> {
        self[id].redirect().filter(|_| !self.redirect_retired(id))
    }

    // An alias must keep its physical link to the primary for removal. When
    // the primary redirects, use that edge and its modifier for dispatch.
    pub(super) fn redirect_edge(&self, id: NodeId) -> Option<(NodeId, Redirection)> {
        let edge = self.active_redirect(id)?;
        if let AttachedNode::Command(command) = &self[id]
            && self.aliases.contains_key(command.meta.literal.as_ref())
            && let Some(primary) = self.resolve(edge)
            && let Some(redirect) = self.active_redirect(primary)
        {
            return Some((primary, redirect));
        }
        Some((id, edge))
    }

    /// A redirect can enter a branch below its permission checks.
    pub(super) fn path_permitted(&self, id: NodeId, permitted: &impl Fn(NodeId) -> bool) -> bool {
        let Some(parent) = self[id].owned_node_data_ref().parent else {
            return true;
        };
        self.path_permitted(parent, permitted) && permitted(id)
    }

    pub(super) fn redirect_retired(&self, id: NodeId) -> bool {
        self[id]
            .owned_node_data_ref()
            .registration
            .as_ref()
            .is_some_and(|r| r.redirect_retired())
    }

    /// Remove whole branches and detach redirects to the removed nodes.
    /// IDs are snapshot-local. Only the unchanged prefix retains its positions.
    /// Registered aliases are local redirects and follow their primary here.
    pub(super) fn remove_roots(&mut self, mut pending: Vec<NodeId>) -> bool {
        #[derive(Clone, Default)]
        struct Branch {
            children: usize,
            removed: bool,
        }

        if pending.is_empty() {
            return false;
        }
        let index = |id: NodeId| id.0.get() - 1;
        let mut branches = vec![Branch::default(); self.nodes.len()];
        let mut incoming = FxHashMap::<NodeId, Vec<NodeId>>::default();
        for (id, node) in self.iter_with_ids() {
            branches[index(id)].children = node.children_ref().len();
            if let Some(redirect) = node.redirect() {
                if let Some(target) = self.resolve(redirect) {
                    incoming.entry(target).or_default().push(id);
                } else if matches!(redirect, Redirection::Local(_)) {
                    // An unresolved global ID can be a forward reference.
                    pending.push(id);
                }
            }
        }
        // A child may disappear before or after its parent's redirect.
        // Propagate both changes before renumbering any nodes.
        while let Some(id) = pending.pop() {
            if id == ROOT_NODE_ID || std::mem::replace(&mut branches[index(id)].removed, true) {
                continue;
            }
            let removed = &self.nodes[index(id)];
            if let Some(registration) = &removed.owned_node_data_ref().registration {
                registration.retire();
            }
            pending.extend(removed.children_ref().values().copied());

            if let Some(parent) = removed.owned_node_data_ref().parent {
                let branch = &mut branches[index(parent)];
                branch.children -= 1;
                let node = &self.nodes[index(parent)];
                if !branch.removed
                    && branch.children == 0
                    && node.command().is_none()
                    && node.redirect().is_none()
                {
                    pending.push(parent);
                }
            }

            if let Some(dependents) = incoming.remove(&id) {
                for source in dependents {
                    let node = &mut self.nodes[index(source)];
                    // Aliases copy their primary's executor.
                    let alias = matches!(node, AttachedNode::Command(cmd)
                        if self.aliases.contains_key(cmd.meta.literal.as_ref()));
                    if alias || (node.command().is_none() && branches[index(source)].children == 0)
                    {
                        pending.push(source);
                    } else {
                        node.set_redirect(None);
                        let data = node.owned_node_data_mut_ref();
                        if let Some(registration) = &data.registration {
                            registration.retire_redirect();
                        }
                        data.modifier = super::RedirectModifier::KeepSource;
                        data.forks = false;
                    }
                }
            }
        }

        let mut next = 0;
        let remap: Vec<_> = branches
            .into_iter()
            .map(|branch| {
                (!branch.removed).then(|| {
                    next += 1;
                    NodeId(NonZero::new(next).expect("valid node index"))
                })
            })
            .collect();
        self.compact(&remap);
        true
    }

    fn compact(&mut self, remap: &[Option<NodeId>]) {
        let translate = |id: NodeId| remap[id.0.get() - 1];
        let update = |id: &mut NodeId| {
            translate(*id).is_some_and(|new| {
                *id = new;
                true
            })
        };
        self.ids_map.retain(|_, id| update(id));
        let mut positions = remap.iter();
        self.nodes.retain_mut(|node| {
            if positions.next().expect("valid node index").is_none() {
                return false;
            }
            if let Some(parent) = &mut node.owned_node_data_mut_ref().parent {
                *parent = translate(*parent).expect("surviving nodes have surviving parents");
            }
            node.children_mut_ref().retain(|_, id| update(id));
            if let Some(Redirection::Local(id)) = node.redirect_mut_ref() {
                *id = translate(*id).expect("dependent redirects removed");
            }
            true
        });
        let roots = self.nodes[0].children_ref();
        self.aliases
            .retain(|name, _| roots.contains_key(name.as_ref()));
        self.owners
            .retain(|name, _| roots.contains_key(name.as_ref()));
    }

    /// Returns the number of nodes in this tree.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.nodes.len()
    }

    /// Returns `true` if the tree has no nodes.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        false
    }

    /// Allocates a new [`NodeId`] by creating a new unique one.
    const fn alloc(&self) -> NodeId {
        NodeId(NonZero::new(self.len() + 1).expect("expected a non-zero id"))
    }

    /// Helper to attach a given [`AttachedNode`], returning
    /// its [`NodeId`].
    fn add(&mut self, node: AttachedNode<S>) -> NodeId {
        let global_id = node.global_id();
        let local_id = self.alloc();

        for &child in node.children_ref().values() {
            self[child].owned_node_data_mut_ref().parent = Some(local_id);
        }
        self.nodes.push(node);
        self.ids_map.insert(global_id, local_id);

        local_id
    }

    // Merge before allocating an ID. Attaching first leaves an orphan for
    // every repeated definition, including a copy of its executor.
    fn attach(
        &mut self,
        node: DetachedNode<S>,
        existing: Option<NodeId>,
        scope: Option<&Arc<CommandScope>>,
    ) -> NodeId {
        let mut node = node.decompose();
        if let Some(scope) = scope {
            let registration = existing
                .and_then(|id| self[id].owned_node_data_ref().registration.clone())
                .unwrap_or_else(|| Registration::new(scope));
            registration.bind(&mut node.owned, node.redirect.is_some());
        }
        if let Some(id) = existing {
            self.ids_map.insert(node.owned.global_id, id);
            // An extension must not bypass either definition's permissions.
            if scope.is_some() {
                self[id]
                    .owned_node_data_mut_ref()
                    .requirements
                    .0
                    .extend(node.owned.requirements.0);
            }
            if node.owned.command.is_some() {
                self[id].set_command(node.owned.command);
            }
            for (name, child) in node.children {
                let previous = self[id].children_ref().get(&name).copied();
                let child_id = self.attach(child, previous, scope);
                self[child_id].owned_node_data_mut_ref().parent = Some(id);
                self[id].children_mut_ref().insert(name, child_id);
            }
            return id;
        }
        let mut children = FxHashMap::with_capacity_and_hasher(node.children.len(), FxBuildHasher);
        for (name, child) in node.children {
            children.insert(name, self.attach(child, None, scope));
        }
        self.add(AttachedNode::from_parts(
            node.owned,
            children,
            node.redirect,
            node.meta,
        ))
    }

    /// Gets the size of this [`Tree`], which is the number of nodes this tree contains.
    #[must_use]
    pub const fn size(&self) -> usize {
        self.len()
    }

    /// Gets the size of this [`Tree`], which is the number of nodes this tree contains.
    #[must_use]
    pub fn size_nonzero(&self) -> NonZero<usize> {
        self.len()
            .try_into()
            .expect("Expected non-zero size, but Tree was somehow zero-sized")
    }

    /// Adds a [`CommandDetachedNode`] to the root node of this tree.
    pub fn add_child_to_root(&mut self, node: impl Into<CommandDetachedNode<S>>) -> CommandNodeId {
        CommandNodeId(self.add_child(ROOT_NODE_ID, node.into()).0)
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

        let name = node.name();
        let existing = self[parent].children_ref().get(&name).copied();
        let scope = if parent == ROOT_NODE_ID {
            self.owners.get(name.as_str()).map(|family| &family.scope)
        } else {
            self[parent]
                .owned_node_data_ref()
                .registration
                .as_ref()
                .map(|registration| registration.scope())
        }
        .cloned();
        let child = self.attach(node, existing, scope.as_ref());
        self[child].owned_node_data_mut_ref().parent = Some(parent);
        self[parent].children_mut_ref().insert(name, child);
        child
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
        self.branch_available(node) && self[node].requirements().evaluate(source)
    }

    pub(super) fn branch_available(&self, node: NodeId) -> bool {
        self[node].owned_node_data_ref().is_active()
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
                if !node.owned.is_active() {
                    return Err(crate::errors::error_types::DISPATCHER_UNKNOWN_COMMAND
                        .create(reader, TextComponent::text(node.meta.name.to_string())));
                }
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

    /// Look up a redirect target that survives renumbering of the command tree.
    #[must_use]
    pub fn command_global_id(&self, name: &str) -> Option<GlobalNodeId> {
        self.get(name).map(|id| self[id].owned.global_id)
    }

    // Validate against the snapshot being extended. Forward references must
    // resolve inside this registration.
    pub(super) fn validate_registration(
        &self,
        node: &CommandDetachedNode<S>,
    ) -> Result<(), RegistrationError> {
        let mut ids = FxHashSet::default();
        let mut targets = Vec::new();
        let existing = self.get(&node.meta.literal).map(NodeId::from);
        let mut pending = vec![(
            node.owned.global_id,
            node.redirect,
            &node.children,
            existing,
        )];
        while let Some((id, redirect, children, existing)) = pending.pop() {
            if !ids.insert(id)
                || self
                    .ids_map
                    .get(&id)
                    .is_some_and(|&old| Some(old) != existing)
            {
                return Err(RegistrationError::DuplicateNode(id));
            }
            if let Some(target) = redirect {
                // Replacing an edge would also replace its modifier and
                // retirement state in contexts that have already been parsed.
                if let Some(old) = existing {
                    return Err(RegistrationError::RedirectOnExistingNode(
                        self[old].usage_text(),
                    ));
                }
                match target {
                    // Local indices are meaningful only inside the snapshot
                    // where they were read. Even built-ins can move on removal.
                    Redirection::Local(_) => {
                        return Err(RegistrationError::InvalidRedirect(target));
                    }
                    Redirection::Global(global) if !self.ids_map.contains_key(&global) => {
                        targets.push(global);
                    }
                    _ => {}
                }
            }
            for (name, child) in children {
                let attached =
                    existing.and_then(|parent| self[parent].children_ref().get(name).copied());
                // A parser and its suggestion provider form one declaration.
                // Even the same Rust type can carry different opaque state.
                if let Some(old) = attached
                    && !matches!(
                        (&self[old], child),
                        (AttachedNode::Literal(_), DetachedNode::Literal(_))
                    )
                {
                    return Err(RegistrationError::IncompatibleNode(name.clone()));
                }
                let (id, redirect, children) = match child {
                    DetachedNode::Command(n) => (n.owned.global_id, n.redirect, &n.children),
                    DetachedNode::Literal(n) => (n.owned.global_id, n.redirect, &n.children),
                    DetachedNode::Argument(n) => (n.owned.global_id, n.redirect, &n.children),
                };
                pending.push((id, redirect, children, attached));
            }
        }
        if let Some(missing) = targets.into_iter().find(|id| !ids.contains(id)) {
            return Err(RegistrationError::InvalidRedirect(missing.into()));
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
        self[ROOT_NODE_ID]
            .children_ref()
            .get(name)
            .filter(|id| self.is_command_node(**id))
            .map(|id| CommandNodeId(id.0))
    }

    /// Returns an iterator to all the nodes of this tree.
    pub fn iter(&self) -> std::slice::Iter<'_, AttachedNode<S>> {
        self.nodes.iter()
    }

    /// Visit nodes in storage order with their IDs in this snapshot.
    pub fn iter_with_ids(&self) -> impl ExactSizeIterator<Item = (NodeId, &AttachedNode<S>)> {
        self.nodes.iter().enumerate().map(|(index, node)| {
            (
                NodeId(NonZero::new(index + 1).expect("one-based node ID")),
                node,
            )
        })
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
    fn only_global_ids_survive_a_pruned_forward_redirect() {
        use crate::node::{dispatcher::CommandDispatcher, registration::CommandScope};
        use std::sync::Arc;
        let mut dispatcher = CommandDispatcher::<DummySource>::new();
        let command = |name| CommandArgumentBuilder::new(name, "");
        let scope = Arc::new(CommandScope::default());
        dispatcher.register(command("fixed"));
        let fixed = dispatcher.tree.command_global_id("fixed").unwrap();
        let future = command("future");
        let reused = dispatcher.register(command("via").redirect(future.id()));
        dispatcher.register(command("other"));
        dispatcher
            .register_owned(&scope, future.build(), &[], None)
            .unwrap();
        assert!(dispatcher.unregister_owner(&scope));
        assert_eq!(dispatcher.tree.get("other"), Some(reused));
        let invalid = command("invalid").redirect(reused).build();
        assert!(
            dispatcher
                .register_owned(&scope, invalid, &[], None)
                .is_err()
        );
        let valid = command("valid").redirect(fixed).build();
        dispatcher.register_owned(&scope, valid, &[], None).unwrap();
    }

    #[test]
    fn plugin_redirect_cannot_follow_a_reused_local_id() {
        let mut tree = Tree::<DummySource>::new();
        tree.add_child_to_root(CommandArgumentBuilder::new("builtin", ""));
        let builtin = tree.command_global_id("builtin").unwrap();
        let first = tree.add_child_to_root(CommandArgumentBuilder::new("first", ""));
        tree.add_child_to_root(CommandArgumentBuilder::new("second", ""));
        let stable = tree.command_global_id("first").unwrap();
        let local = CommandArgumentBuilder::new("dependent", "")
            .then(LiteralArgumentBuilder::new("via").redirect(first))
            .build();
        let command = CommandArgumentBuilder::new("stable", "")
            .redirect(stable)
            .build();
        assert!(tree.validate_registration(&command).is_ok());
        tree.remove_roots(vec![first.into()]);
        assert_eq!(tree.get("second"), Some(first));
        assert!(tree.validate_registration(&local).is_err());
        assert!(tree.validate_registration(&command).is_err());
        assert_eq!(tree.resolve(command.redirect.unwrap()), None);
        let fixed = CommandArgumentBuilder::new("fixed", "")
            .redirect(builtin)
            .build();
        assert!(tree.validate_registration(&fixed).is_ok());
    }

    #[test]
    fn repeated_registration_and_removal_release_all_node_ids() {
        use crate::node::{dispatcher::CommandDispatcher, registration::CommandScope};
        use std::sync::Arc;
        let mut dispatcher = CommandDispatcher::<DummySource>::new();
        dispatcher.register(CommandArgumentBuilder::new("builtin", ""));
        for _ in 0..100 {
            let scope = Arc::new(CommandScope::default());
            let root = || CommandArgumentBuilder::new("tool", "");
            let target = LiteralArgumentBuilder::new("target");
            let redirect = LiteralArgumentBuilder::new("via").redirect(target.id());
            let command = root().then(redirect).then(target);
            dispatcher
                .register_owned(&scope, command.build(), &["alias".into()], None)
                .unwrap();
            dispatcher
                .register_owned(
                    &scope,
                    root().then(LiteralArgumentBuilder::new("target")).build(),
                    &[],
                    None,
                )
                .unwrap();
            assert!(!dispatcher.unregister_owner(&Arc::new(CommandScope::default())));
            assert_eq!(dispatcher.tree.len(), 6);
            assert!(dispatcher.unregister_owner(&scope));
            assert_eq!(dispatcher.tree.len(), 2);
            assert_eq!(dispatcher.tree.ids_map.len(), 2);
            assert!(dispatcher.tree.aliases.is_empty());
            assert!(dispatcher.tree.owners.is_empty());
        }
    }

    #[test]
    fn removing_interdependent_commands_in_any_order_preserves_the_tree() {
        use crate::{
            CommandContext, CommandDispatcher,
            argument_builder::{command, literal},
            node::{registration::CommandScope, tree::ROOT_NODE_ID},
        };
        use std::sync::Arc;

        let run = |_: &CommandContext| Ok(1);
        let source = DummySource::dummy();
        for first in 0..3 {
            for second in (0..3).filter(|&n| n != first) {
                let scopes =
                    ["alpha", "beta", "gamma"].map(|name| Arc::new(CommandScope::new(name)));
                let mut dispatcher = CommandDispatcher::new();
                let fixed =
                    dispatcher.register(command("builtin", "").then(literal("run").executes(run)));
                let fixed_id = dispatcher.tree[fixed].owned.global_id;
                let initial = dispatcher.tree.len();
                let a = command("alpha", "").then(literal("run").executes(run));
                let b = command("beta", "")
                    .then(literal("via").redirect(a.id()))
                    .then(literal("local").executes(run));
                let c = command("gamma", "")
                    .then(literal("via").redirect(b.id()))
                    .then(literal("fallback").redirect(fixed_id));
                for (index, node) in [a, b, c].into_iter().enumerate() {
                    dispatcher
                        .register_owned(
                            &scopes[index],
                            node.build(),
                            &[format!("alias{index}")],
                            None,
                        )
                        .unwrap();
                }
                let old = dispatcher.clone();
                let pending = old.parse_input("alias2 via via run", &source);
                assert_eq!(old.execute_input("alias2 via via run", &source), Ok(1));
                let mut active = [true; 3];
                for index in [first, second, 3 - first - second] {
                    assert!(dispatcher.unregister_owner(&scopes[index]));
                    assert!(!dispatcher.unregister_owner(&scopes[index]));
                    active[index] = false;
                    let tree = &dispatcher.tree;
                    // Every stored node has exactly one path from the root.
                    let mut seen = vec![false; tree.len()];
                    let mut stack = vec![ROOT_NODE_ID];
                    while let Some(id) = stack.pop() {
                        assert!(!std::mem::replace(&mut seen[id.0.get() - 1], true));
                        let node = &tree[id];
                        assert_eq!(tree.ids_map.get(&node.global_id()), Some(&id));
                        assert!(node.owned_node_data_ref().is_active());
                        if let Some(edge) = node.redirect() {
                            assert!(tree.resolve(edge).is_some());
                        }
                        for &child in node.children_ref().values() {
                            assert_eq!(tree[child].owned_node_data_ref().parent, Some(id));
                            stack.push(child);
                        }
                    }
                    assert!(seen.into_iter().all(|v| v));
                    assert_eq!(tree.ids_map.len(), tree.len());
                    assert_eq!(tree.aliases.len(), active.iter().filter(|&&v| v).count());
                    assert_eq!(tree.owners.len(), tree.aliases.len());
                    assert_eq!(dispatcher.execute_input("builtin run", &source), Ok(1));
                    for commands in [&old, &dispatcher] {
                        for (path, expected) in [
                            ("alias0 run", active[0]),
                            ("alias1 local", active[1]),
                            ("alias1 via run", active[1] && active[0]),
                            ("alias2 via local", active[2] && active[1]),
                            ("alias2 via via run", active.into_iter().all(|v| v)),
                            ("alias2 fallback run", active[2]),
                        ] {
                            assert_eq!(
                                commands.execute_input(path, &source).is_ok(),
                                expected,
                                "{path}, {active:?}"
                            );
                        }
                    }
                }
                assert!(old.execute(pending).is_err());
                assert_eq!(dispatcher.tree.len(), initial);
            }
        }
    }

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
