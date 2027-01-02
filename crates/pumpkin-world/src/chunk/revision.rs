//! Chunk encoders read each part of a snapshot under a separate lock.
//! Writers publish a revision before unlocking so encoders can detect changes
//! between reads.

use std::ops::{Deref, DerefMut};
use std::sync::{
    LockResult, Mutex, MutexGuard, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard,
    TryLockError, TryLockResult,
    atomic::{AtomicU64, Ordering},
};

/// Tracks changes to one input of a chunk snapshot.
pub struct SnapshotLock<L> {
    inner: L,
    revision: AtomicU64,
}

impl<L> From<L> for SnapshotLock<L> {
    fn from(inner: L) -> Self {
        Self {
            inner,
            revision: AtomicU64::new(0),
        }
    }
}

impl<L> SnapshotLock<L> {
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }

    fn track<G>(&self, guard: LockResult<G>) -> LockResult<SnapshotGuard<'_, G>> {
        let wrap = |inner| SnapshotGuard {
            inner,
            revision: &self.revision,
            written: false,
        };
        guard
            .map(wrap)
            .map_err(|error| PoisonError::new(wrap(error.into_inner())))
    }

    fn try_track<G>(&self, guard: TryLockResult<G>) -> TryLockResult<SnapshotGuard<'_, G>> {
        match guard {
            Ok(inner) => self.track(Ok(inner)).map_err(Into::into),
            Err(TryLockError::Poisoned(error)) => self.track(Err(error)).map_err(Into::into),
            Err(TryLockError::WouldBlock) => Err(TryLockError::WouldBlock),
        }
    }
}

impl<T> SnapshotLock<Mutex<T>> {
    pub fn lock(&self) -> LockResult<SnapshotGuard<'_, MutexGuard<'_, T>>> {
        self.track(self.inner.lock())
    }

    pub fn try_lock(&self) -> TryLockResult<SnapshotGuard<'_, MutexGuard<'_, T>>> {
        self.try_track(self.inner.try_lock())
    }
}

impl<T> SnapshotLock<RwLock<T>> {
    pub fn read(&self) -> LockResult<RwLockReadGuard<'_, T>> {
        self.inner.read()
    }

    pub fn try_read(&self) -> TryLockResult<RwLockReadGuard<'_, T>> {
        self.inner.try_read()
    }

    pub fn write(&self) -> LockResult<SnapshotGuard<'_, RwLockWriteGuard<'_, T>>> {
        self.track(self.inner.write())
    }

    pub fn try_write(&self) -> TryLockResult<SnapshotGuard<'_, RwLockWriteGuard<'_, T>>> {
        self.try_track(self.inner.try_write())
    }
}

pub struct SnapshotGuard<'a, G> {
    inner: G,
    revision: &'a AtomicU64,
    written: bool,
}

impl<G: Deref> Deref for SnapshotGuard<'_, G> {
    type Target = G::Target;

    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

impl<G: DerefMut> DerefMut for SnapshotGuard<'_, G> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.written = true;
        &mut self.inner
    }
}

impl<G> Drop for SnapshotGuard<'_, G> {
    fn drop(&mut self) {
        if self.written {
            // The lock serializes writers, so the counter needs no atomic increment.
            let next = self.revision.load(Ordering::Relaxed).wrapping_add(1);
            self.revision.store(next, Ordering::Release);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_writer_publishes_one_revision_and_readers_publish_none() {
        let lock = SnapshotLock::from(RwLock::new([0, 1]));
        assert_eq!(lock.try_read().unwrap()[0], 0);
        assert_eq!(lock.write().unwrap()[1], 1);
        assert_eq!(lock.revision(), 0);
        let mut writer = lock.try_write().unwrap();
        writer[0] = 2;
        writer[1] = 3;
        assert!(matches!(lock.try_read(), Err(TryLockError::WouldBlock)));
        drop(writer);
        assert_eq!(lock.revision(), 1);
        assert_eq!(*lock.read().unwrap(), [2, 3]);
    }

    #[test]
    fn a_panicking_writer_and_a_recovered_guard_both_publish_writes() {
        let lock = SnapshotLock::from(Mutex::new(0));
        assert!(
            std::panic::catch_unwind(|| {
                let mut writer = lock.lock().unwrap();
                *writer = 2;
                panic!("injected failure");
            })
            .is_err()
        );
        assert_eq!(lock.revision(), 1);
        let Err(TryLockError::Poisoned(error)) = lock.try_lock() else {
            panic!("the write panic must poison the lock");
        };
        *error.into_inner() = 4;
        assert_eq!(lock.revision(), 2);
        assert_eq!(*lock.lock().unwrap_or_else(PoisonError::into_inner), 4);
        assert_eq!(lock.revision(), 2);
    }
}
