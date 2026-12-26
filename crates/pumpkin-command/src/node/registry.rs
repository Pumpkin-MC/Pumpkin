//! The server publishes immutable command trees. Dispatch and suggestions do
//! not take the writer lock. A plugin can change only its current load.
use super::{
    detached::CommandDetachedNode,
    dispatcher::CommandDispatcher,
    registration::{CommandScope, RegistrationError},
};
use crate::source::{CommandSource, DummySource};
use arc_swap::{ArcSwap, Guard};
use std::sync::{
    Arc, Mutex, PoisonError,
    atomic::{AtomicBool, Ordering},
};

/// The only writer of a command tree with removable registrations.
/// Snapshots can be cloned, but only the registry may revoke callbacks.
pub struct CommandRegistry<S: CommandSource = DummySource> {
    current: ArcSwap<CommandDispatcher<S>>,
    writer: Mutex<()>,
    refresh_pending: AtomicBool,
}

impl<S: CommandSource> CommandRegistry<S> {
    /// Start with a set of permanent commands.
    ///
    /// # Panics
    /// Panics if the dispatcher already contains callbacks from a live registry.
    #[must_use]
    pub fn new(dispatcher: CommandDispatcher<S>) -> Self {
        assert!(
            dispatcher.tree.is_standalone(),
            "cannot adopt another registry's callbacks"
        );
        Self {
            current: ArcSwap::from_pointee(dispatcher),
            writer: Mutex::new(()),
            refresh_pending: AtomicBool::new(false),
        }
    }

    /// Borrow the current immutable snapshot for a dispatch or a query.
    #[must_use]
    pub fn load(&self) -> Guard<Arc<CommandDispatcher<S>>> {
        self.current.load()
    }

    /// Keep a snapshot across operations. Its callbacks still observe retirement.
    #[must_use]
    pub fn load_full(&self) -> Arc<CommandDispatcher<S>> {
        self.current.load_full()
    }

    /// Validate a prepared command list before sending it. A removal revokes
    /// callbacks and redirects before swapping the tree, so wait for that
    /// transaction to finish before comparing snapshot identities.
    #[must_use]
    pub fn is_current(&self, snapshot: &Arc<CommandDispatcher<S>>) -> bool {
        let _writer = self.writer.lock().unwrap_or_else(PoisonError::into_inner);
        Arc::ptr_eq(snapshot, &self.current.load())
    }

    /// Publish a complete registration, returning the skipped aliases.
    ///
    /// # Errors
    /// Rejected names, declarations or redirects leave the current tree intact.
    pub fn register(
        &self,
        owner: &Arc<CommandScope>,
        node: &CommandDetachedNode<S>,
        aliases: &[String],
        permission: Option<&str>,
    ) -> Result<Vec<String>, RegistrationError> {
        // Keep both inputs alive until the lock is released. Even a rejected
        // registration or a replaced executor may own a reentrant destructor.
        let guard = self.writer.lock().unwrap_or_else(PoisonError::into_inner);
        let mut next = (**self.current.load()).clone();
        let conflicts = next.register_owned(owner, node.clone(), aliases, permission)?;
        owner.mark_published();
        let previous = self.current.swap(Arc::new(next));
        drop(guard);
        self.invalidate();
        drop(previous);
        Ok(conflicts)
    }

    /// Remove the given command and its aliases if owned by this scope.
    pub fn unregister(&self, owner: &Arc<CommandScope>, name: &str) -> bool {
        self.remove(owner, Some(name)).is_some()
    }

    /// Close admission and remove all roots in one writer transaction. Hold the
    /// old tree through `on_unload` so its destructors can rely on the hook.
    pub fn close(&self, owner: &Arc<CommandScope>) -> Option<Arc<CommandDispatcher<S>>> {
        self.remove(owner, None)
    }

    fn remove(
        &self,
        owner: &Arc<CommandScope>,
        name: Option<&str>,
    ) -> Option<Arc<CommandDispatcher<S>>> {
        let _writer = self.writer.lock().unwrap_or_else(PoisonError::into_inner);
        if name.is_none() {
            owner.close();
        }
        if !owner.has_published() {
            return None;
        }
        let mut next = (**self.current.load()).clone();
        let removed = match name {
            Some(name) => next.unregister_owned(owner, name),
            None => next.unregister_owner(owner),
        };
        if !removed {
            return None;
        }
        // No other writer can win after revocation. The new snapshot will
        // never be visible while a displaced callback can still be admitted.
        let previous = self.current.swap(Arc::new(next));
        self.invalidate();
        Some(previous)
    }

    /// Request a refresh, e.g. after an external permission change.
    pub fn invalidate(&self) {
        self.refresh_pending.store(true, Ordering::Release);
    }

    /// Consume all pending refresh requests.
    #[must_use]
    pub fn take_refresh(&self) -> bool {
        self.refresh_pending.swap(false, Ordering::AcqRel)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ArgumentBuilder, argument_builder::command};

    #[test]
    #[should_panic(expected = "cannot adopt another registry's callbacks")]
    fn a_snapshot_cannot_grant_a_second_writer_access_to_callbacks() {
        let registry = CommandRegistry::new(CommandDispatcher::<DummySource>::new());
        let owner = Arc::new(CommandScope::new("demo"));
        registry
            .register(&owner, &command("example", "").build(), &[], None)
            .unwrap();
        let _copy = CommandRegistry::new((*registry.load_full()).clone());
    }
}
