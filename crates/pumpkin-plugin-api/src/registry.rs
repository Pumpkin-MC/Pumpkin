//! Guest-side handler tables. IDs are stable indices and are never reused.
//!
//! Every handler belongs to the plugin that registered it (see [`crate::owner`]) and is dropped
//! when that plugin unloads.

use std::{
    collections::BTreeMap,
    future::Future,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use crate::owner::{self, OwnerId};

/// A table whose handlers can be dropped by owner.
trait OwnedTable: Sync {
    fn drop_owner(&self, owner: OwnerId);
}

/// Every table that has had a handler registered.
static TABLES: Mutex<Vec<&'static dyn OwnedTable>> = Mutex::new(Vec::new());

/// Drops every handler `owner` registered.
pub fn drop_owner(owner: OwnerId) {
    let tables = TABLES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    for table in tables {
        table.drop_owner(owner);
    }
}

/// A boxed callback future that need not be `Send`.
pub type LocalBoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;

struct RegistryInner<T: ?Sized> {
    next_id: u32,
    entries: BTreeMap<u32, (OwnerId, Arc<T>)>,
}

/// Stores shared handlers without holding a lock while they execute.
pub struct Registry<T: ?Sized> {
    inner: Mutex<RegistryInner<T>>,
    listed: AtomicBool,
}

impl<T: ?Sized + Send + Sync + 'static> OwnedTable for Registry<T> {
    fn drop_owner(&self, owner: OwnerId) {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entries
            .retain(|_, (entry_owner, _)| *entry_owner != owner);
    }
}

impl<T: ?Sized + Send + Sync + 'static> Registry<T> {
    pub const fn new() -> Self {
        Self {
            inner: Mutex::new(RegistryInner {
                next_id: 0,
                entries: BTreeMap::new(),
            }),
            listed: AtomicBool::new(false),
        }
    }

    /// Adds `handler` for the plugin the running code belongs to.
    #[expect(clippy::expect_used, reason = "handler IDs must fit in u32")]
    pub fn register(&'static self, handler: Arc<T>) -> u32 {
        if !self.listed.swap(true, Ordering::Relaxed) {
            TABLES
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(self);
        }
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        let id = inner.next_id;
        inner.next_id = inner
            .next_id
            .checked_add(1)
            .expect("handler ID space exhausted");
        inner.entries.insert(id, (owner::current(), handler));
        id
    }

    /// The handler and the plugin it belongs to. Run it with [`owner::scope`] as that plugin.
    pub fn get(&self, id: u32) -> Option<(OwnerId, Arc<T>)> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entries
            .get(&id)
            .map(|(owner, handler)| (*owner, Arc::clone(handler)))
    }

    /// The ids of the handlers `owner` registered.
    pub fn ids_of(&self, owner: OwnerId) -> Vec<u32> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entries
            .iter()
            .filter(|(_, (entry_owner, _))| *entry_owner == owner)
            .map(|(id, _)| *id)
            .collect()
    }

    /// Removes a handler without making its ID available for another registration.
    pub fn take(&self, id: u32) -> Option<Arc<T>> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entries
            .remove(&id)
            .map(|(_, handler)| handler)
    }
}

#[cfg(test)]
mod tests {
    use super::Registry;
    use std::sync::Arc;

    #[test]
    fn removed_ids_are_not_reused() {
        static REGISTRY: Registry<i32> = Registry::new();
        let registry = &REGISTRY;
        let first = registry.register(Arc::new(10));
        let second = registry.register(Arc::new(20));
        assert_eq!(registry.take(first).as_deref(), Some(&10));
        assert!(registry.take(first).is_none());
        assert!(registry.get(first).is_none());
        assert_eq!(registry.get(second).map(|(_, h)| *h), Some(20));
        let third = registry.register(Arc::new(30));
        assert!(third > second);
        assert_eq!(registry.get(third).map(|(_, h)| *h), Some(30));
        assert!(registry.get(u32::MAX).is_none());
        assert!(registry.take(u32::MAX).is_none());
    }
}
