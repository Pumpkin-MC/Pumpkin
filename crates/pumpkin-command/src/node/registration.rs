//! Callback admission is independent of the lifetime of a dispatcher snapshot.
//! An old parse can keep an executor alive without retaining permission to run it.
use super::detached::{CommandDetachedNode, DetachedNode};
use super::dispatcher::CommandOwner;
use super::{OwnedNodeData, RedirectModifier, Requirement};
use crate::context::command_context::CommandContext;
use crate::errors::error_types::DISPATCHER_UNKNOWN_COMMAND;
use crate::source::CommandSource;
use pumpkin_util::text::TextComponent;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

const CLOSED: usize = 1 << (usize::BITS - 1);

/// Shared by all command families of a single plugin load.
pub struct CommandScope {
    pub(super) owner: CommandOwner,
    state: AtomicUsize,
}

impl CommandScope {
    #[must_use]
    pub const fn new(owner: CommandOwner) -> Self {
        Self {
            owner,
            state: AtomicUsize::new(0),
        }
    }

    #[must_use]
    pub const fn owner(&self) -> CommandOwner {
        self.owner
    }

    /// Linearizes with admission. Existing permits remain valid until dropped.
    pub fn close(&self) {
        self.state.fetch_or(CLOSED, Ordering::AcqRel);
    }

    #[must_use]
    pub fn is_drained(&self) -> bool {
        self.state.load(Ordering::Acquire) == CLOSED
    }
}

// Permission names belong to the candidate tree. Only the revocation state
// is shared with snapshots published before an extension.
#[derive(Clone)]
pub(super) struct CommandFamily {
    pub(super) registration: Arc<Registration>,
    permissions: Arc<[Arc<str>]>,
}

impl CommandFamily {
    pub(super) fn new(scope: Arc<CommandScope>) -> Self {
        Self {
            registration: Arc::new(Registration::new(scope)),
            permissions: Arc::default(),
        }
    }

    pub(super) fn bind<S: CommandSource>(
        &mut self,
        node: &mut CommandDetachedNode<S>,
        permission: Option<&str>,
        merging: bool,
    ) {
        if let Some(name) = permission
            && !self.permissions.iter().any(|p| p.as_ref() == name)
        {
            let name = Arc::<str>::from(name);
            self.permissions = self
                .permissions
                .iter()
                .cloned()
                .chain([name.clone()])
                .collect();
            node.owned
                .requirements
                .0
                .push(Requirement(Arc::new(move |source| {
                    source.has_permission(&name)
                })));
        }
        self.registration.bind(node, merging);
    }
}

pub(super) struct Registration {
    pub(super) scope: Arc<CommandScope>,
    retired: AtomicBool,
}

pub(super) struct Permit<'a>(&'a CommandScope);

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        self.0.state.fetch_sub(1, Ordering::Release);
    }
}

impl Registration {
    const fn new(scope: Arc<CommandScope>) -> Self {
        Self {
            scope,
            retired: AtomicBool::new(false),
        }
    }

    pub(super) fn is_retired(&self) -> bool {
        self.retired.load(Ordering::Acquire)
            || self.scope.state.load(Ordering::Acquire) & CLOSED != 0
    }

    pub(super) fn retire(&self) {
        self.retired.store(true, Ordering::Release);
    }

    pub(super) fn enter(&self) -> Option<Permit<'_>> {
        self.scope
            .state
            .try_update(Ordering::Acquire, Ordering::Relaxed, |count| {
                (count < CLOSED - 1).then_some(count.wrapping_add(1))
            })
            .ok()?;
        let permit = Permit(&self.scope);
        (!self.retired.load(Ordering::Acquire)).then_some(permit)
    }

    fn bind<S: CommandSource>(self: &Arc<Self>, node: &mut CommandDetachedNode<S>, merging: bool) {
        node.meta.description.to_mut();
        self.bind_owned(&mut node.owned, node.redirect.is_some());
        if !merging && node.owned.requirements.0.is_empty() {
            let registration = self.clone();
            node.owned
                .requirements
                .0
                .push(Requirement(Arc::new(move |_| {
                    registration.enter().is_some()
                })));
        }
        for child in node.children.values_mut() {
            self.bind_child(child);
        }
    }

    fn bind_child<S: CommandSource>(self: &Arc<Self>, node: &mut DetachedNode<S>) {
        let children = match node {
            DetachedNode::Command(command) => return self.bind(command, false),
            DetachedNode::Literal(literal) => {
                literal.meta.literal.to_mut();
                self.bind_owned(&mut literal.owned, literal.redirect.is_some());
                &mut literal.children
            }
            DetachedNode::Argument(arg) => {
                arg.meta.name.to_mut();
                arg.meta.registration = Some(self.clone());
                self.bind_owned(&mut arg.owned, arg.redirect.is_some());
                &mut arg.children
            }
        };
        for child in children.values_mut() {
            self.bind_child(child);
        }
    }

    // Command contexts copy these trait objects out of the tree. Guard the
    // objects themselves so parsing before unload cannot bypass retirement.
    fn bind_owned<S: CommandSource>(
        self: &Arc<Self>,
        data: &mut OwnedNodeData<S>,
        redirects: bool,
    ) {
        if let Some(command) = data.command.take() {
            let registration = self.clone();
            data.command = Some(Arc::new(move |ctx: &CommandContext<S>| {
                let _permit = registration.enter().ok_or_else(|| unavailable(ctx))?;
                command.execute(ctx)
            }));
        }
        // A parsed redirect can reach a different owner's live executor.
        if redirects {
            let registration = self.clone();
            let original = data.modifier.clone();
            data.modifier = RedirectModifier::Custom(Arc::new(move |ctx| {
                let _permit = registration.enter().ok_or_else(|| unavailable(ctx))?;
                original.sources(ctx)
            }));
        }
        for predicate in &mut data.requirements.0 {
            let registration = self.clone();
            let original = predicate.clone();
            *predicate = Requirement(Arc::new(move |source| {
                registration
                    .enter()
                    .is_some_and(|_permit| original.evaluate(source))
            }));
        }
    }
}

fn unavailable<S: CommandSource>(
    ctx: &CommandContext<S>,
) -> crate::errors::command_syntax_error::CommandSyntaxError {
    DISPATCHER_UNKNOWN_COMMAND.create_without_context(TextComponent::text(ctx.input.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::argument_builder::{
        ArgumentBuilder, CommandArgumentBuilder, RequiredArgumentBuilder, literal,
    };
    use crate::argument_types::core::integer::IntegerArgumentType;
    use crate::node::attached::AttachedNode;
    use crate::node::dispatcher::CommandDispatcher;
    use crate::source::DummySource;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn only_admitted_callbacks_finish_and_old_parses_do_not_pin_the_new_tree() {
        let owner = CommandOwner {
            manager: 2,
            token: 5,
        };
        let scope = Arc::new(CommandScope::new(owner));
        let (entered, started) = mpsc::channel();
        let marker = Arc::new(41);
        let weak = Arc::downgrade(&marker);
        let mut old = CommandDispatcher::new();
        let executor = move |_: &CommandContext| {
            let (finish, resume) = mpsc::channel();
            entered.send(finish).expect("unexpected second invocation");
            // Dropping the sender on assertion failure also releases the callback.
            let _ = resume.recv();
            Ok(*marker)
        };
        let command = CommandArgumentBuilder::new("old", "").executes(executor);
        old.register_owned(&scope, command.build(), &["alias".into()], None)
            .unwrap();
        let source = DummySource::dummy();
        let pending = old.parse_input("alias", &source);
        let mut next = old.clone();
        std::thread::scope(|threads| {
            let running = threads.spawn(|| old.execute_input("old", &source));
            let finish = started.recv_timeout(Duration::from_secs(10)).unwrap();
            drop(started);
            scope.close();
            assert!(!scope.is_drained());
            assert!(next.unregister_owner(owner));
            old.retire_removed(&next);
            finish.send(()).unwrap();
            assert_eq!(running.join().unwrap(), Ok(41));
        });
        assert!(scope.is_drained());
        assert!(old.execute(pending).is_err());
        assert!(weak.upgrade().is_some());
        drop(old);
        assert!(weak.upgrade().is_none());
        assert_eq!(next.tree.len(), 1);
    }

    #[test]
    fn publishing_removal_revokes_only_that_family() {
        let owner = CommandOwner {
            manager: 1,
            token: 1,
        };
        let scope = Arc::new(CommandScope::new(owner));
        let mut old = CommandDispatcher::new();
        let source = DummySource::dummy();
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let command = CommandArgumentBuilder::new("first", "")
            .requires(move |_: &DummySource| {
                counter.fetch_add(1, Ordering::Relaxed);
                true
            })
            .then(literal("mode"))
            .then(
                RequiredArgumentBuilder::new("n", IntegerArgumentType::new(1, 10))
                    .executes(|_: &CommandContext| Ok(1)),
            );
        old.register_owned(&scope, command.build(), &["f".into()], None)
            .unwrap();
        old.register_owned(
            &scope,
            CommandArgumentBuilder::new("second", "")
                .executes(|_: &CommandContext| Ok(2))
                .build(),
            &[],
            None,
        )
        .unwrap();
        let pending = old.parse_input("first 3", &source);
        let completion = old.parse_input("f ", &source);
        let mut next = old.clone();
        assert!(next.unregister_owned(owner, "first"));
        // A speculative removal has no effect until its publication succeeds.
        assert_eq!(old.execute_input("first 2", &source), Ok(1));
        assert!(!old.suggest("f ", &source).is_empty());
        old.retire_removed(&next);
        let before = calls.load(Ordering::Relaxed);
        assert!(old.execute(pending).is_err());
        assert!(old.get_completion_suggestions_at_end(completion).is_empty());
        assert!(old.execute_input("first 4", &source).is_err());
        assert_eq!(calls.load(Ordering::Relaxed), before);
        assert_eq!(old.execute_input("second", &source), Ok(2));
        let arg = old
            .tree
            .iter()
            .find_map(|node| match node {
                AttachedNode::Argument(arg) => Some(arg),
                _ => None,
            })
            .unwrap();
        assert!(arg.meta.callbacks().is_none());
    }
}
