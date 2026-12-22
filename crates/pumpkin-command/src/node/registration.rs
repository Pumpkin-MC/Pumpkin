//! Callback admission is independent of the lifetime of a dispatcher snapshot.
//! An old parse can keep an executor alive without retaining permission to run it.
use super::detached::{CommandDetachedNode, DetachedNode};
use super::{OwnedNodeData, RedirectModifier, Requirement};
use crate::context::command_context::CommandContext;
use crate::errors::error_types::DISPATCHER_UNKNOWN_COMMAND;
use crate::source::CommandSource;
use pumpkin_util::text::TextComponent;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Shared by exactly one plugin load. Registrations compare scopes by Arc identity.
#[derive(Default)]
pub struct CommandScope {
    closed: AtomicBool,
}

impl CommandScope {
    pub fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
    }

    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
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

impl Registration {
    const fn new(scope: Arc<CommandScope>) -> Self {
        Self {
            scope,
            retired: AtomicBool::new(false),
        }
    }

    pub(super) fn is_retired(&self) -> bool {
        self.retired.load(Ordering::Acquire) || self.scope.is_closed()
    }

    pub(super) fn retire(&self) {
        self.retired.store(true, Ordering::Release);
    }

    fn bind<S: CommandSource>(self: &Arc<Self>, node: &mut CommandDetachedNode<S>, merging: bool) {
        node.meta.description.to_mut();
        self.bind_owned(&mut node.owned, node.redirect.is_some());
        if !merging && node.owned.requirements.0.is_empty() {
            let registration = self.clone();
            node.owned
                .requirements
                .0
                .push(Requirement(Arc::new(move |_| !registration.is_retired())));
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
                if registration.is_retired() {
                    return Err(unavailable(ctx));
                }
                command.execute(ctx)
            }));
        }
        // A parsed redirect can reach a different owner's live executor.
        if redirects {
            let registration = self.clone();
            let original = std::mem::replace(&mut data.modifier, RedirectModifier::KeepSource);
            data.modifier = RedirectModifier::Custom(Arc::new(move |ctx| {
                if registration.is_retired()
                    || ctx
                        .nodes
                        .last()
                        .is_some_and(|n| ctx.tree.redirect_retired(n.node))
                {
                    return Err(unavailable(ctx));
                }
                original.sources(ctx)
            }));
        }
        for predicate in &mut data.requirements.0 {
            let registration = self.clone();
            let original = predicate.clone();
            *predicate = Requirement(Arc::new(move |source| {
                !registration.is_retired() && original.evaluate(source)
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
    use std::sync::{atomic::AtomicUsize, mpsc};
    use std::time::Duration;

    #[test]
    fn retirement_allows_running_callbacks_to_finish() {
        let scope = Arc::new(CommandScope::default());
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
            assert!(old.execute(pending).is_err());
            assert!(next.unregister_owner(&scope));
            old.retire_removed(&next);
            finish.send(()).unwrap();
            assert_eq!(running.join().unwrap(), Ok(41));
        });
        assert!(weak.upgrade().is_some());
        drop(old);
        assert!(weak.upgrade().is_none());
        assert_eq!(next.tree.len(), 1);
    }

    #[test]
    fn retiring_a_nested_target_keeps_the_redirects_own_executor() {
        let mut old = CommandDispatcher::new();
        let target = Arc::new(CommandScope::default());
        let caller = Arc::new(CommandScope::default());
        let source = DummySource::dummy();
        let sub = literal("sub").then(literal("run").executes(|_: &CommandContext| Ok(1)));
        let id = sub.id();
        let remote = CommandArgumentBuilder::new("remote", "").then(sub);
        old.register_owned(&target, remote.build(), &[], None)
            .unwrap();
        let local = CommandArgumentBuilder::new("local", "")
            .then(
                literal("via")
                    .executes(|_: &CommandContext| Ok(2))
                    .redirect(id),
            )
            .then(literal("only").redirect(id));
        old.register_owned(&caller, local.build(), &[], None)
            .unwrap();
        assert_eq!(old.execute_input("local via run", &source), Ok(1));
        let pending = old.parse_input("local via ", &source);
        let mut next = old.clone();
        assert!(next.unregister_owned(&target, "remote"));
        assert_eq!(old.suggest("local via ", &source)[0].suggestion, "run");
        old.retire_removed(&next);
        assert!(old.get_completion_suggestions_at_end(pending).is_empty());
        for dispatcher in [&old, &next] {
            assert_eq!(dispatcher.execute_input("local via", &source), Ok(2));
            assert!(dispatcher.execute_input("local via run", &source).is_err());
            assert!(dispatcher.suggest("local o", &source).is_empty());
        }
    }

    #[test]
    fn removal_prunes_only_branches_that_lose_their_last_child() {
        let mut old = CommandDispatcher::new();
        let target = Arc::new(CommandScope::default());
        let caller = Arc::new(CommandScope::default());
        let source = DummySource::dummy();
        let command = |name| CommandArgumentBuilder::new(name, "");
        let remote = command("remote").then(literal("shared"));
        let id = remote.id();
        old.register_owned(&target, remote.build(), &[], None)
            .unwrap();

        // Extensions can add children to a redirect.
        old.register_owned(
            &caller,
            command("link").redirect(id).build(),
            &["shortcut".into()],
            None,
        )
        .unwrap();
        old.register_owned(
            &caller,
            command("link").then(literal("only").redirect(id)).build(),
            &[],
            None,
        )
        .unwrap();
        let group = || literal("shop").then(literal("buy").redirect(id));
        old.register_owned(&caller, command("empty").then(group()).build(), &[], None)
            .unwrap();
        old.register_owned(&caller, command("local").redirect(id).build(), &[], None)
            .unwrap();
        let local = command("local")
            .then(group())
            .then(literal("keep").executes(|_: &CommandContext| Ok(7)));
        old.register_owned(&caller, local.build(), &[], None)
            .unwrap();
        old.register_owned(&caller, command("reserved").build(), &[], None)
            .unwrap();

        let mut next = old.clone();
        assert!(next.unregister_owner(&target));
        for name in ["link", "shortcut", "empty"] {
            assert!(!next.has_command(name), "{name}");
        }
        assert!(next.has_command("reserved"));
        assert_eq!(old.suggest("local s", &source)[0].suggestion, "shared");
        old.retire_removed(&next);
        for dispatcher in [&old, &next] {
            assert!(dispatcher.suggest("local s", &source).is_empty());
            assert_eq!(dispatcher.suggest("local k", &source)[0].suggestion, "keep");
            assert_eq!(dispatcher.execute_input("local keep", &source), Ok(7));
        }
        next.register_owned(&target, command("link").build(), &[], None)
            .unwrap();
    }

    #[test]
    fn completion_omits_commands_retired_by_a_later_predicate() {
        let mut dispatcher = CommandDispatcher::new();
        let scope = Arc::new(CommandScope::default());
        let calls = Arc::new(AtomicUsize::new(0));
        for name in ["one", "two"] {
            let close = Arc::clone(&scope);
            let seen = Arc::clone(&calls);
            let command = CommandArgumentBuilder::new(name, "").requires(move |_: &DummySource| {
                if seen.fetch_add(1, Ordering::Relaxed) == 1 {
                    close.close();
                }
                true
            });
            dispatcher
                .register_owned(&scope, command.build(), &[], None)
                .unwrap();
        }
        assert!(dispatcher.suggest("", &DummySource::dummy()).is_empty());
        assert_eq!(calls.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn publishing_removal_revokes_only_that_family() {
        let scope = Arc::new(CommandScope::default());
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
        assert!(next.unregister_owned(&scope, "first"));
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
