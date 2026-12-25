//! The lock of [`super::BlockEntityChanges`], small on every platform.
//!
//! On Apple platforms the std mutex boxes a 64-byte `pthread_mutex_t`. `os_unfair_lock` needs
//! 4 bytes and no allocation, and exists since macOS 10.12, the oldest version Rust supports.
//! Locking twice on one thread aborts there, and deadlocks elsewhere.

pub use imp::Lock;

#[cfg(not(target_vendor = "apple"))]
mod imp {
    use std::sync::{Mutex, MutexGuard, PoisonError};

    pub struct Lock<T>(Mutex<T>);

    impl<T> Lock<T> {
        pub const fn new(data: T) -> Self {
            Self(Mutex::new(data))
        }

        pub fn lock(&self) -> MutexGuard<'_, T> {
            self.0.lock().unwrap_or_else(PoisonError::into_inner)
        }
    }
}

#[cfg(target_vendor = "apple")]
mod imp {
    use std::cell::UnsafeCell;
    use std::marker::PhantomData;
    use std::ops::{Deref, DerefMut};

    pub struct Lock<T> {
        raw: UnsafeCell<libc::os_unfair_lock>,
        data: UnsafeCell<T>,
    }

    // SAFETY: only the thread that holds `raw` reaches `data`, so sharing the lock only moves
    // the access to `T` between threads.
    unsafe impl<T: Send> Sync for Lock<T> {}

    impl<T> Lock<T> {
        pub const fn new(data: T) -> Self {
            Self {
                raw: UnsafeCell::new(libc::OS_UNFAIR_LOCK_INIT),
                data: UnsafeCell::new(data),
            }
        }

        pub fn lock(&self) -> LockGuard<'_, T> {
            // SAFETY: `raw` is initialized, and the guard's borrow keeps it in place while held.
            unsafe { libc::os_unfair_lock_lock(self.raw.get()) };
            LockGuard {
                lock: self,
                not_send: PhantomData,
            }
        }
    }

    /// Unlocks on drop. Not `Send`: the thread that locked has to unlock.
    pub struct LockGuard<'a, T> {
        lock: &'a Lock<T>,
        not_send: PhantomData<*const ()>,
    }

    impl<T> Deref for LockGuard<'_, T> {
        type Target = T;

        fn deref(&self) -> &T {
            // SAFETY: the guard holds the lock, so nothing else changes `data`.
            unsafe { &*self.lock.data.get() }
        }
    }

    impl<T> DerefMut for LockGuard<'_, T> {
        fn deref_mut(&mut self) -> &mut T {
            // SAFETY: the guard holds the lock and is borrowed mutably, so this is the only access.
            unsafe { &mut *self.lock.data.get() }
        }
    }

    impl<T> Drop for LockGuard<'_, T> {
        fn drop(&mut self) {
            // SAFETY: this guard locked `raw`, on this thread because it is not `Send`.
            unsafe { libc::os_unfair_lock_unlock(self.lock.raw.get()) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Lock;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::{Arc, mpsc};
    use std::thread;

    #[test]
    fn threads_do_not_lose_updates() {
        const THREADS: usize = 4;
        const ROUNDS: usize = if cfg!(miri) { 50 } else { 20_000 };
        // Two fields that only stay equal if no thread sees another's half-done update.
        let lock = Lock::new((0usize, 0usize));
        thread::scope(|scope| {
            for _ in 0..THREADS {
                scope.spawn(|| {
                    for _ in 0..ROUNDS {
                        let mut data = lock.lock();
                        assert_eq!(data.0, data.1);
                        data.0 += 1;
                        data.1 += 1;
                    }
                });
            }
        });
        assert_eq!(*lock.lock(), (THREADS * ROUNDS, THREADS * ROUNDS));
    }

    #[test]
    fn a_held_lock_blocks_other_threads() {
        let lock = Lock::new(0);
        let (about_to_lock, waits) = mpsc::channel();
        thread::scope(|scope| {
            let mut held = lock.lock();
            let other = scope.spawn(|| {
                about_to_lock.send(()).unwrap();
                *lock.lock()
            });
            waits.recv().unwrap();
            for _ in 0..100 {
                thread::yield_now();
            }
            assert!(!other.is_finished());
            *held = 1;
            drop(held);
            assert_eq!(other.join().unwrap(), 1);
        });
    }

    #[test]
    fn a_panic_while_locked_releases_the_lock() {
        let lock = Lock::new(1);
        let result = catch_unwind(AssertUnwindSafe(|| {
            let mut data = lock.lock();
            *data = 2;
            panic!("while locked");
        }));
        assert!(result.is_err());
        assert_eq!(*lock.lock(), 2);
    }

    #[test]
    fn the_lock_drops_its_data_once() {
        let data = Arc::new(());
        let lock = Lock::new(Some(data.clone()));
        *lock.lock() = Some(data.clone());
        assert_eq!(Arc::strong_count(&data), 2);
        drop(lock);
        assert_eq!(Arc::strong_count(&data), 1);
    }
}
