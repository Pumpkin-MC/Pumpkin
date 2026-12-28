//! Removing a command prevents new calls even through previously parsed input.
//! Calls already in progress can finish.
use super::detached::{CommandDetachedNode, GlobalNodeId};
use super::{OwnedNodeData, RedirectModifier, Redirection, Requirement};
use crate::context::command_context::CommandContext;
use crate::errors::error_types::DISPATCHER_UNKNOWN_COMMAND;
use crate::source::CommandSource;
use pumpkin_util::text::TextComponent;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Groups commands from one plugin load. Ownership is checked with [`Arc::ptr_eq`].
#[derive(Default)]
pub struct CommandScope {
    pub(super) name: String,
    closed: AtomicBool,
    published: AtomicBool,
    pub(super) loading: AtomicBool,
}

impl CommandScope {
    /// Creates a fresh scope. The name is used only for help listings.
    #[must_use]
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            ..Self::default()
        }
    }

    /// Creates a scope whose automatic command list refresh waits for plugin initialization.
    #[must_use]
    pub fn loading(name: impl Into<String>) -> Self {
        Self {
            loading: AtomicBool::new(true),
            ..Self::new(name)
        }
    }

    pub(super) fn mark_published(&self) {
        self.published.store(true, Ordering::Release);
    }

    /// Returns whether this load has ever published a command.
    /// Removing the last command leaves this flag set because old snapshots may still exist.
    #[must_use]
    pub fn has_published(&self) -> bool {
        self.published.load(Ordering::Acquire)
    }

    pub(super) fn close(&self) {
        self.closed.store(true, Ordering::Release);
    }

    /// Returns whether this scope has stopped accepting registrations and calls.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }
}

/// Why a command registration failed. The published tree remains unchanged.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum RegistrationError {
    #[error("the plugin is unloading")]
    Closed,
    #[error("invalid command name {0:?}")]
    InvalidName(String),
    #[error("duplicate command name {0:?}")]
    DuplicateName(String),
    #[error("command name {0:?} is already in use")]
    Occupied(String),
    #[error("cannot merge a non-literal node at {0:?}")]
    IncompatibleNode(String),
    #[error("cannot add a redirect to existing node {0:?}")]
    RedirectOnExistingNode(String),
    #[error("missing or snapshot-local redirect target {0:?}")]
    InvalidRedirect(Redirection),
    #[error("duplicate command node ID {0:?}")]
    DuplicateNode(GlobalNodeId),
}

// Extensions add requirements to the primary and all its aliases in the new snapshot.
#[derive(Clone)]
pub(super) struct CommandFamily {
    pub(super) scope: Arc<CommandScope>,
    permissions: Vec<Arc<str>>,
}

impl CommandFamily {
    pub(super) const fn new(scope: Arc<CommandScope>) -> Self {
        Self {
            scope,
            permissions: Vec::new(),
        }
    }

    pub(super) fn require<S: CommandSource>(
        &mut self,
        node: &mut CommandDetachedNode<S>,
        permission: &str,
    ) {
        if !self.permissions.iter().any(|p| p.as_ref() == permission) {
            let name = Arc::<str>::from(permission);
            self.permissions.push(name.clone());
            node.owned.requirements.0.insert(
                0,
                Requirement::from(move |source: &S| source.has_permission(&name)),
            );
        }
    }
}

// All snapshots share these flags. A redirect can expire while the node stays usable.
pub(super) struct Registration {
    scope: Arc<CommandScope>,
    retired: AtomicBool,
    redirect_retired: AtomicBool,
}

impl Registration {
    pub(super) fn new(scope: &Arc<CommandScope>) -> Arc<Self> {
        Arc::new(Self {
            scope: scope.clone(),
            retired: AtomicBool::new(false),
            redirect_retired: AtomicBool::new(false),
        })
    }

    pub(super) fn is_retired(&self) -> bool {
        self.retired.load(Ordering::Acquire) || self.scope.is_closed()
    }

    pub(super) const fn scope(&self) -> &Arc<CommandScope> {
        &self.scope
    }

    pub(super) fn redirect_retired(&self) -> bool {
        self.redirect_retired.load(Ordering::Acquire) || self.is_retired()
    }

    pub(super) fn retire(&self) {
        self.retired.store(true, Ordering::Release);
    }

    pub(super) fn retire_redirect(&self) {
        self.redirect_retired.store(true, Ordering::Release);
    }

    // Parsed contexts hold callbacks directly, so each callback must check its own lifetime.
    pub(super) fn bind<S: CommandSource>(
        self: &Arc<Self>,
        data: &mut OwnedNodeData<S>,
        redirects: bool,
    ) {
        data.registration = Some(self.clone());
        if let Some(command) = data.command.take() {
            let registration = self.clone();
            data.command = Some(Arc::new(move |ctx: &CommandContext<S>| {
                if registration.is_retired() {
                    return Err(unavailable(ctx));
                }
                command.execute(ctx)
            }));
        }
        if redirects {
            let registration = self.clone();
            let original = std::mem::replace(&mut data.modifier, RedirectModifier::KeepSource);
            data.modifier = RedirectModifier::Custom(Arc::new(move |ctx| {
                if registration.redirect_retired() {
                    return Err(unavailable(ctx));
                }
                original.sources(ctx)
            }));
        }
        for predicate in &mut data.requirements.0 {
            let registration = self.clone();
            let original = predicate.clone();
            *predicate = Requirement::with_input(move |source, input| {
                !registration.is_retired() && original.0(source, input)
            });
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
        ArgumentBuilder, CommandArgumentBuilder, RequiredArgumentBuilder, argument, command,
        literal,
    };
    use crate::argument_types::core::integer::IntegerArgumentType;
    use crate::node::attached::AttachedNode;
    use crate::node::dispatcher::CommandDispatcher;
    use crate::source::DummySource;
    use std::sync::{atomic::AtomicUsize, mpsc};
    use std::time::Duration;

    #[test]
    fn incompatible_extensions_leave_the_whole_family_unchanged() {
        use RegistrationError::{IncompatibleNode, RedirectOnExistingNode};

        let mut dispatcher = CommandDispatcher::new();
        let scope = Arc::new(CommandScope::default());
        let source = DummySource::dummy();
        let run = |_: &CommandContext| Ok(1);
        let root = || command("demo", "");
        let value = || argument("value", IntegerArgumentType::new(1, 10));
        let initial = root()
            .then(literal("run").executes(run))
            .then(value().executes(run));
        dispatcher
            .register_owned(&scope, initial.build(), &["d".into()], None)
            .unwrap();
        for (extension, error) in [
            (
                root().then(argument("run", IntegerArgumentType::any())),
                IncompatibleNode("run".into()),
            ),
            (
                root().then(literal("value")),
                IncompatibleNode("value".into()),
            ),
            (
                root().then(value().then(literal("more").executes(run))),
                IncompatibleNode("value".into()),
            ),
            (
                root().redirect(Redirection::Root),
                RedirectOnExistingNode("demo".into()),
            ),
        ] {
            let rejected = extension.requires(|_: &DummySource| false).build();
            let id = rejected.owned.global_id;
            assert_eq!(
                dispatcher.register_owned(&scope, rejected, &["extra".into()], Some("extra")),
                Err(error)
            );
            assert!(!dispatcher.has_command("extra"));
            assert!(dispatcher.tree.resolve(id.into()).is_none());
            assert_eq!(dispatcher.execute_input("d run", &source), Ok(1));
            assert_eq!(dispatcher.execute_input("demo 8", &source), Ok(1));
        }
        let valid = root().then(literal("run").then(literal("more").executes(run)));
        dispatcher
            .register_owned(&scope, valid.build(), &[], None)
            .unwrap();
        assert_eq!(dispatcher.execute_input("d run more", &source), Ok(1));
    }

    #[test]
    fn client_metadata_uses_the_live_parser_only_until_retirement() {
        use crate::{
            argument_types::argument_type::{ArgumentType, JavaClientArgumentType},
            errors::command_syntax_error::CommandSyntaxError,
            string_reader::StringReader,
        };
        use pumpkin_protocol::java::client::play::SuggestionProviders;
        use std::sync::atomic::AtomicI32;

        struct Limit(Arc<AtomicI32>);

        impl ArgumentType for Limit {
            type Item = i32;

            fn parse(&self, reader: &mut StringReader) -> Result<i32, CommandSyntaxError> {
                reader.read_int()
            }

            fn client_side_parser(&self) -> JavaClientArgumentType {
                let max = self.0.load(Ordering::Relaxed);
                assert!(max > 0, "retired parser called");
                JavaClientArgumentType::Integer {
                    min: None,
                    max: Some(max),
                }
            }

            fn override_suggestion_providers(&self) -> Option<SuggestionProviders> {
                let max = self.0.load(Ordering::Relaxed);
                assert!(max > 0, "retired provider called");
                (max > 10).then_some(SuggestionProviders::AskServer)
            }
        }

        let scope = Arc::new(CommandScope::default());
        let mut old = CommandDispatcher::new();
        let limit = Arc::new(AtomicI32::new(10));
        let node = command("demo", "").then(argument("count", Limit(limit.clone())));
        old.register_owned(&scope, node.build(), &[], None).unwrap();
        let root = old.tree.get("demo").unwrap();
        let id = old.tree[root].children["count"];
        let AttachedNode::Argument(arg) = &old.tree[id] else {
            panic!("missing argument");
        };
        assert!(arg.client_suggestions().is_none());
        limit.store(20, Ordering::Relaxed);
        assert!(matches!(
            arg.client_parser(),
            JavaClientArgumentType::Integer { max: Some(20), .. }
        ));
        assert!(matches!(
            arg.client_suggestions(),
            Some(SuggestionProviders::AskServer)
        ));

        assert!(old.clone().unregister_owner(&scope));
        limit.store(0, Ordering::Relaxed);
        assert!(matches!(
            arg.client_parser(),
            JavaClientArgumentType::Integer { max: Some(10), .. }
        ));
        assert!(arg.client_suggestions().is_none());
    }

    #[test]
    fn appending_to_an_owned_parent_guards_the_new_executor() {
        let mut old = CommandDispatcher::new();
        let scope = Arc::new(CommandScope::default());
        old.register_owned(&scope, command("demo", "").build(), &[], None)
            .unwrap();
        let root = old.tree.get("demo").unwrap();
        old.tree.add_child(
            root.into(),
            literal("run").executes(|_: &CommandContext| Ok(7)),
        );
        let source = DummySource::dummy();
        assert_eq!(old.execute_input("demo run", &source), Ok(7));
        let parsed = old.parse_input("demo run", &source);
        let mut next = old.clone();
        assert!(next.unregister_owner(&scope));
        assert!(old.execute(parsed).is_err());
    }

    #[test]
    fn aliases_follow_the_primary_modifier_until_retirement() {
        let mut old = CommandDispatcher::new();
        let scope = Arc::new(CommandScope::default());
        let source = DummySource::dummy();
        old.register(
            command("target", "")
                .executes(|_: &CommandContext| Ok(1))
                .then(literal("run").executes(|_: &CommandContext| Ok(7))),
        );
        let target = old.tree.command_global_id("target").unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&hits);
        let modifier = RedirectModifier::Custom(Arc::new(move |ctx: &CommandContext| {
            count.fetch_add(1, Ordering::Relaxed);
            Ok(vec![ctx.source.clone()])
        }));
        let redirect = command("demo", "").redirect_with_modifier(target, modifier);
        old.register_owned(&scope, redirect.build(), &["d".into()], None)
            .unwrap();
        for name in ["demo", "d"] {
            assert!(old.execute_input(name, &source).is_err());
            assert_eq!(old.execute_input(&format!("{name} run"), &source), Ok(7));
            assert_eq!(
                old.suggest(&format!("{name} "), &source)[0].suggestion,
                "run"
            );
            assert_eq!(
                &*old.get_permitted_command_usage(&source, name).unwrap().1,
                format!("/{name} run")
            );
        }
        let pending = old.parse_input("d run", &source);
        let mut next = old.clone();
        assert!(next.unregister_owned(&scope, "/D"));
        assert!(old.execute(pending).is_err());
        assert_eq!(hits.load(Ordering::Relaxed), 2);
        assert_eq!(next.execute_input("target run", &source), Ok(7));
    }

    #[test]
    fn extensions_share_root_permissions_with_existing_aliases() {
        #[derive(Clone)]
        struct Source {
            checks: Arc<AtomicUsize>,
            allowed: bool,
        }
        impl CommandSource for Source {
            fn send_message(&self, _: TextComponent) {}
            fn has_permission(&self, permission: &str) -> bool {
                self.checks.fetch_add(1, Ordering::Relaxed);
                permission == "demo:use" || self.allowed
            }
        }
        let scope = Arc::new(CommandScope::default());
        let mut dispatcher = CommandDispatcher::new();
        let command = || CommandArgumentBuilder::new("example", "");
        let run = |_: &CommandContext<Source>| Ok(1);
        dispatcher
            .register_owned(
                &scope,
                command().then(literal("old").executes(run)).build(),
                &["short".into()],
                Some("demo:use"),
            )
            .unwrap();
        dispatcher
            .register_owned(
                &scope,
                command().then(literal("new").executes(run)).build(),
                &[],
                Some("demo:use"),
            )
            .unwrap();
        dispatcher
            .register_owned(
                &scope,
                command().executes(run).build(),
                &[],
                Some("demo:edit"),
            )
            .unwrap();
        let mut source = Source {
            checks: Arc::default(),
            allowed: false,
        };
        assert!(dispatcher.execute_input("short old", &source).is_err());
        assert!(dispatcher.execute_input("example new", &source).is_err());
        source.allowed = true;
        source.checks.store(0, Ordering::Relaxed);
        assert_eq!(dispatcher.execute_input("short", &source), Ok(1));
        assert_eq!(source.checks.load(Ordering::Relaxed), 2);
        assert_eq!(dispatcher.execute_input("short new", &source), Ok(1));

        source.checks.store(0, Ordering::Relaxed);
        let access = dispatcher.cached_access(&source);
        let alias = dispatcher.tree.get("short").unwrap();
        let primary = access(alias.into()).redirect_target().unwrap();
        assert!(access(primary).is_visible());
        assert_eq!(source.checks.load(Ordering::Relaxed), 2);
    }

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
        assert_eq!(old.suggest("local via ", &source)[0].suggestion, "run");
        assert!(next.unregister_owned(&target, "remote"));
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

        // Local children become reachable once the redirect target disappears.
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
        old.register_owned(
            &caller,
            command("local").redirect(id).build(),
            &["alias".into()],
            None,
        )
        .unwrap();
        let local = command("local")
            .then(group())
            .then(literal("keep").executes(|_: &CommandContext| Ok(7)));
        old.register_owned(&caller, local.build(), &[], None)
            .unwrap();
        old.register_owned(&caller, command("reserved").build(), &[], None)
            .unwrap();

        let mut next = old.clone();
        assert_eq!(old.suggest("local s", &source)[0].suggestion, "shared");
        assert_eq!(old.suggest("alias s", &source)[0].suggestion, "shared");
        assert!(next.unregister_owner(&target));
        for name in ["link", "shortcut", "empty"] {
            assert!(!next.has_command(name), "{name}");
        }
        assert!(next.has_command("reserved"));
        for dispatcher in [&old, &next] {
            assert!(dispatcher.suggest("local s", &source).is_empty());
            assert_eq!(dispatcher.suggest("local k", &source)[0].suggestion, "keep");
            assert_eq!(dispatcher.execute_input("local keep", &source), Ok(7));
            assert_eq!(dispatcher.execute_input("alias keep", &source), Ok(7));
            assert_eq!(dispatcher.suggest("alias k", &source)[0].suggestion, "keep");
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
        assert_eq!(old.execute_input("first 2", &source), Ok(1));
        assert!(!old.suggest("f ", &source).is_empty());
        assert!(next.unregister_owned(&scope, "first"));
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
        assert!(!arg.owned.is_active());
    }
}
