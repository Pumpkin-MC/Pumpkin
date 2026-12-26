//! Dispatch and completion read snapshots without taking the writer lock.
//! Removing a command revokes its callbacks across all snapshots.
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

/// Serializes command changes and publishes a new snapshot after each successful edit.
pub struct CommandRegistry<S: CommandSource = DummySource> {
    current: ArcSwap<CommandDispatcher<S>>,
    writer: Mutex<()>,
    refresh_pending: AtomicBool,
}

impl<S: CommandSource> CommandRegistry<S> {
    /// Creates a registry from a standalone dispatcher.
    ///
    /// # Panics
    /// Panics if the dispatcher contains registrations owned by another registry.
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

    /// Borrows the current snapshot.
    #[must_use]
    pub fn load(&self) -> Guard<Arc<CommandDispatcher<S>>> {
        self.current.load()
    }

    /// Returns an owned reference to the current snapshot.
    #[must_use]
    pub fn load_full(&self) -> Arc<CommandDispatcher<S>> {
        self.current.load_full()
    }

    /// Checks whether this snapshot is current, waiting for any write in progress.
    #[must_use]
    pub fn is_current(&self, snapshot: &Arc<CommandDispatcher<S>>) -> bool {
        // A removal revokes callbacks before publishing the new tree.
        let _writer = self.writer.lock().unwrap_or_else(PoisonError::into_inner);
        Arc::ptr_eq(snapshot, &self.current.load())
    }

    /// Registers or extends a command and returns the aliases skipped due to conflicts.
    ///
    /// Only the owning scope can extend a command. Each added permission applies
    /// to the whole command, including its existing aliases.
    ///
    /// # Errors
    /// Returns [`RegistrationError`] for a closed scope, an occupied primary name,
    /// an incompatible extension, a duplicate node ID or an invalid redirect.
    pub fn register(
        &self,
        owner: &Arc<CommandScope>,
        node: &CommandDetachedNode<S>,
        aliases: &[String],
        permission: Option<&str>,
    ) -> Result<Vec<String>, RegistrationError> {
        // Keep the input and old tree alive until unlock. Plugin destructors can re-enter here.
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

    /// Removes a command and its aliases by primary name or alias.
    /// Returns `false` if the name is missing or belongs to another scope.
    pub fn unregister(&self, owner: &Arc<CommandScope>, name: &str) -> bool {
        self.remove(owner, Some(name)).is_some()
    }

    /// Closes the scope and removes its commands and aliases in one write.
    ///
    /// Returns the previous snapshot if any commands were removed. Keep it through
    /// `on_unload` so the hook can stop work that command destructors may wait for.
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
        let previous = self.current.swap(Arc::new(next));
        self.invalidate();
        Some(previous)
    }

    /// Requests a client command list refresh.
    pub fn invalidate(&self) {
        self.refresh_pending.store(true, Ordering::Release);
    }

    /// Returns whether a refresh was requested and clears the pending flag.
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
