use super::registration::CommandFamily;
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
use std::sync::atomic::{AtomicBool, Ordering};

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
    // Node one changes with every registration. The middle segment is shared
    // by snapshots, and only the suffix is rebuilt when plugins leave.
    root: AttachedNode<S>,
    builtins: Arc<[AttachedNode<S>]>,
    builtin_ids: Arc<FxHashMap<GlobalNodeId, NodeId>>,
    nodes: Vec<AttachedNode<S>>,

    // A plugin redirect can disappear independently of its source command.
    retired_redirects: FxHashMap<GlobalNodeId, Arc<AtomicBool>>,
    // Snapshots share this flag until a removal changes their redirect set.
    stale_branches: Option<Arc<AtomicBool>>,

    /// Keys linking [`GlobalNodeId`] to the [`NodeId`] for this tree.
    /// Useful for redirecting.
    ids_map: FxHashMap<GlobalNodeId, NodeId>,
}

type Nodes<'a, S> = std::slice::Iter<'a, AttachedNode<S>>;
pub type TreeIter<'a, S> =
    std::iter::Chain<std::iter::Chain<Nodes<'a, S>, Nodes<'a, S>>, Nodes<'a, S>>;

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
            root: AttachedNode::Root(node),
            builtins: Arc::default(),
            builtin_ids: Arc::default(),
            nodes: Vec::new(),
            retired_redirects: FxHashMap::default(),
            stale_branches: None,
            ids_map,
        }
    }

    /// Share the server's completed command definitions across snapshots.
    /// Call once, after applying overrides and before registering plugins.
    pub fn freeze_builtins(&mut self) {
        assert!(self.builtin_ids.is_empty() && self.owners.is_empty());
        self.builtins = std::mem::take(&mut self.nodes).into();
        self.builtin_ids = Arc::new(std::mem::take(&mut self.ids_map));
    }

    pub(super) fn retire_removed_redirects(&self, published: &Self) {
        let Some(stale) = &self.stale_branches else {
            return;
        };
        if published
            .stale_branches
            .as_ref()
            .is_some_and(|next| Arc::ptr_eq(next, stale))
        {
            return;
        }
        for (id, flag) in &self.retired_redirects {
            if !published
                .retired_redirects
                .get(id)
                .is_some_and(|next| Arc::ptr_eq(flag, next))
            {
                flag.store(true, Ordering::Release);
            }
        }
        stale.store(true, Ordering::Release);
    }

    pub(super) fn active_redirect(&self, id: NodeId) -> Option<Redirection> {
        self[id].redirect().filter(|_| !self.redirect_retired(id))
    }

    pub(super) fn redirect_retired(&self, id: NodeId) -> bool {
        self[id].redirect().is_some()
            && self
                .retired_redirects
                .get(&self[id].global_id())
                .is_some_and(|flag| flag.load(Ordering::Acquire))
    }

    /// Remove whole branches and detach redirects to the removed nodes.
    /// IDs are snapshot-local. The root and built-ins retain their positions.
    /// Registered aliases are local redirects and follow their primary here.
    pub(super) fn remove_roots(&mut self, mut pending: Vec<NodeId>) -> bool {
        #[derive(Clone, Default)]
        struct Branch {
            parent: Option<NodeId>,
            children: usize,
            removed: bool,
        }

        if pending.is_empty() {
            return false;
        }
        let fixed = 1 + self.builtins.len();
        let redirects = self.retired_redirects.len();
        let index = |id: NodeId| id.0.get() - fixed - 1;
        let mut branches = vec![Branch::default(); self.nodes.len()];
        let mut incoming = FxHashMap::<NodeId, Vec<NodeId>>::default();
        for (offset, node) in self.nodes.iter().enumerate() {
            let id = NodeId(NonZero::new(fixed + offset + 1).expect("valid node index"));
            branches[offset].children = node.children_ref().len();
            for &child in node.children_ref().values() {
                branches[index(child)].parent = Some(id);
            }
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
            if id.0.get() <= fixed || std::mem::replace(&mut branches[index(id)].removed, true) {
                continue;
            }
            let removed = &self.nodes[index(id)];
            self.retired_redirects.remove(&removed.global_id());
            pending.extend(removed.children_ref().values().copied());

            if let Some(parent) = branches[index(id)].parent {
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
                        self.retired_redirects.remove(&node.global_id());
                        node.set_redirect(None);
                        let data = node.owned_node_data_mut_ref();
                        data.modifier = super::RedirectModifier::KeepSource;
                        data.forks = false;
                    }
                }
            }
        }

        if self.retired_redirects.len() != redirects {
            self.stale_branches = (!self.retired_redirects.is_empty()).then(Arc::default);
        }
        let mut next = fixed;
        let remap: Vec<_> = branches
            .into_iter()
            .map(|branch| {
                (!branch.removed).then(|| {
                    next += 1;
                    NodeId(NonZero::new(next).expect("valid node index"))
                })
            })
            .collect();
        self.compact(fixed, &remap);
        true
    }

    fn compact(&mut self, fixed: usize, remap: &[Option<NodeId>]) {
        let translate = |id: NodeId| {
            if id.0.get() <= fixed {
                Some(id)
            } else {
                remap[id.0.get() - fixed - 1]
            }
        };
        let update = |id: &mut NodeId| {
            translate(*id).is_some_and(|new| {
                *id = new;
                true
            })
        };
        self.root.children_mut_ref().retain(|_, id| update(id));
        let roots = self.root.children_ref();
        self.aliases
            .retain(|name, _| roots.contains_key(name.as_ref()));
        self.owners
            .retain(|name, _| roots.contains_key(name.as_ref()));
        self.ids_map.retain(|_, id| update(id));
        let mut positions = remap.iter();
        self.nodes.retain_mut(|node| {
            if positions.next().expect("valid node index").is_none() {
                return false;
            }
            node.children_mut_ref().retain(|_, id| update(id));
            if let Some(Redirection::Local(id)) = node.redirect_mut_ref() {
                *id = translate(*id).expect("dependent redirects removed");
            }
            true
        });
    }

    /// Returns the number of nodes in this tree.
    #[must_use]
    pub fn len(&self) -> usize {
        1 + self.builtins.len() + self.nodes.len()
    }

    /// Returns `true` if the tree has no nodes.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        false
    }

    /// Allocates a new [`NodeId`] by creating a new unique one.
    fn alloc(&self) -> NodeId {
        NodeId(NonZero::new(self.len() + 1).expect("expected a non-zero id"))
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

    // Merge before allocating an ID. Attaching first leaves an orphan for
    // every repeated definition, including a copy of its executor.
    fn attach(&mut self, node: DetachedNode<S>, existing: Option<NodeId>, owned: bool) -> NodeId {
        let node = node.decompose();
        if let Some(id) = existing {
            self.ids_map.insert(node.owned.global_id, id);
            // An extension must not bypass either definition's permissions.
            if owned {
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
                let child_id = self.attach(child, previous, owned);
                self[id].children_mut_ref().insert(name, child_id);
            }
            return id;
        }
        let mut children = FxHashMap::with_capacity_and_hasher(node.children.len(), FxBuildHasher);
        for (name, child) in node.children {
            children.insert(name, self.attach(child, None, owned));
        }
        if owned
            && matches!(
                node.redirect,
                Some(Redirection::Global(_) | Redirection::Local(_))
            )
        {
            self.stale_branches.get_or_insert_default();
            self.retired_redirects
                .insert(node.owned.global_id, Arc::new(AtomicBool::new(false)));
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
    pub fn size(&self) -> usize {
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
        let owned = parent == ROOT_NODE_ID && self.owners.contains_key(name.as_str());
        let child = self.attach(node, existing, owned);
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
        node.0.get() <= 1 + self.builtins.len()
            || self
                .stale_branches
                .as_ref()
                .is_none_or(|stale| !stale.load(Ordering::Acquire))
            || self.branch_survives(node)
    }

    // Only old snapshots still contain pruned children. Follow child links
    // without invoking requirements or traversing redirect cycles.
    fn branch_survives(&self, id: NodeId) -> bool {
        let node = &self[id];
        if node.command().is_some() || self.active_redirect(id).is_some() {
            return true;
        }
        if node.children_ref().is_empty() {
            return node.redirect().is_none();
        }
        node.children_ref()
            .values()
            .any(|&child| self.branch_survives(child))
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
                    .callbacks()
                    .ok_or_else(|| {
                        crate::errors::error_types::DISPATCHER_UNKNOWN_COMMAND
                            .create(reader, TextComponent::text(node.meta.name.to_string()))
                    })?
                    .parser()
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

    /// Dynamic local IDs may already have been reused before registration.
    /// Only global references which have not yet resolved can be forward references.
    pub fn plugin_redirect_targets(
        &self,
        node: &CommandDetachedNode<S>,
    ) -> Result<Vec<GlobalNodeId>, NodeId> {
        let mut targets = Vec::new();
        self.collect_targets(node.redirect, &node.children, &mut targets)?;
        Ok(targets)
    }

    fn collect_targets(
        &self,
        redirect: Option<Redirection>,
        children: &FxHashMap<String, DetachedNode<S>>,
        targets: &mut Vec<GlobalNodeId>,
    ) -> Result<(), NodeId> {
        match redirect {
            Some(Redirection::Local(id)) if id.0.get() > 1 + self.builtins.len() => return Err(id),
            Some(Redirection::Global(id)) if self.ids_map.contains_key(&id) => targets.push(id),
            _ => {}
        }
        for child in children.values() {
            let (redirect, children) = match child {
                DetachedNode::Command(n) => (n.redirect, &n.children),
                DetachedNode::Literal(n) => (n.redirect, &n.children),
                DetachedNode::Argument(n) => (n.redirect, &n.children),
            };
            self.collect_targets(redirect, children, targets)?;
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
            Redirection::Global(id) => self
                .ids_map
                .get(&id)
                .or_else(|| self.builtin_ids.get(&id))
                .copied(),
            Redirection::Local(id) => (id.0 <= self.size_nonzero()).then_some(id),
        }
    }

    /// Gets the command node by ID, given its literal.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<CommandNodeId> {
        self.root
            .children_ref()
            .get(name)
            .filter(|id| self.is_command_node(**id))
            .map(|id| CommandNodeId(id.0))
    }

    /// Returns an iterator to all the nodes of this tree.
    pub fn iter(&self) -> TreeIter<'_, S> {
        std::slice::from_ref(&self.root)
            .iter()
            .chain(self.builtins.iter())
            .chain(self.nodes.iter())
    }
}

impl<S: CommandSource> Index<NodeId> for Tree<S> {
    type Output = AttachedNode<S>;

    fn index(&self, index: NodeId) -> &Self::Output {
        let i = index.0.get() - 1;
        if i == 0 {
            &self.root
        } else if i <= self.builtins.len() {
            &self.builtins[i - 1]
        } else {
            &self.nodes[i - 1 - self.builtins.len()]
        }
    }
}

impl<S: CommandSource> IndexMut<NodeId> for Tree<S> {
    fn index_mut(&mut self, index: NodeId) -> &mut Self::Output {
        let i = index.0.get() - 1;
        if i == 0 {
            &mut self.root
        } else if i <= self.builtins.len() {
            &mut Arc::make_mut(&mut self.builtins)[i - 1]
        } else {
            &mut self.nodes[i - 1 - self.builtins.len()]
        }
    }
}

/// Macro helper to create [`Index`] and [`IndexMut`] for [`Tree`] with typed IDs.
macro_rules! impl_index_index_mut {
    ($node_id: ident -> AttachedNode::$attached_node_enum: ident($attached_node: ident)) => {
        impl<S: CommandSource> Index<$node_id> for Tree<S> {
            type Output = $attached_node<S>;

            fn index(&self, index: $node_id) -> &Self::Output {
                if let AttachedNode::$attached_node_enum(node) = &self[NodeId(index.0)] {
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
                if let AttachedNode::$attached_node_enum(node) = &mut self[NodeId(index.0)] {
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
    type IntoIter = TreeIter<'a, S>;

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
    fn plugin_redirect_cannot_follow_a_reused_local_id() {
        let mut tree = Tree::<DummySource>::new();
        let builtin = tree.add_child_to_root(CommandArgumentBuilder::new("builtin", ""));
        tree.freeze_builtins();
        let first = tree.add_child_to_root(CommandArgumentBuilder::new("first", ""));
        tree.add_child_to_root(CommandArgumentBuilder::new("second", ""));
        let stable = tree.command_global_id("first").unwrap();
        let local = CommandArgumentBuilder::new("dependent", "")
            .then(LiteralArgumentBuilder::new("via").redirect(first))
            .build();
        let command = CommandArgumentBuilder::new("stable", "")
            .redirect(stable)
            .build();
        assert_eq!(tree.plugin_redirect_targets(&command).unwrap(), [stable]);
        tree.remove_roots(vec![first.into()]);
        assert_eq!(tree.get("second"), Some(first));
        assert_eq!(tree.plugin_redirect_targets(&local), Err(first.into()));
        assert_eq!(tree.resolve(command.redirect.unwrap()), None);
        let fixed = CommandArgumentBuilder::new("fixed", "")
            .redirect(builtin)
            .build();
        assert!(tree.plugin_redirect_targets(&fixed).is_ok());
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
