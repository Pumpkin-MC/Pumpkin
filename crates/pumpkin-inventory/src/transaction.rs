use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard, TryLockError};

use crate::inventory::Inventory;

/// Keeps checked transactions out of menu interactions, which read and write slots separately.
#[derive(Default)]
pub struct TransactionGate {
    lock: RwLock<()>,
    removed: AtomicBool,
}

impl TransactionGate {
    pub fn interact(&self) -> RwLockReadGuard<'_, ()> {
        self.lock.read().unwrap_or_else(PoisonError::into_inner)
    }

    /// `None` while a menu interaction is running. Never waits, so callbacks fired from an
    /// interaction cannot deadlock.
    pub fn try_transact(&self) -> Option<RwLockWriteGuard<'_, ()>> {
        match self.lock.try_write() {
            Ok(guard) => Some(guard),
            Err(TryLockError::Poisoned(poisoned)) => Some(poisoned.into_inner()),
            Err(TryLockError::WouldBlock) => None,
        }
    }

    /// Call before the contents are dropped, and check [`Self::is_removed`] under the slot lock.
    pub fn mark_removed(&self) {
        self.removed.store(true, Ordering::Release);
        // Wait for a commit that already passed its liveness check to publish dirty flags.
        drop(self.interact());
    }

    pub fn is_removed(&self) -> bool {
        self.removed.load(Ordering::Acquire)
    }
}

/// Holds off checked transactions on `inventories` until the guards are dropped.
#[must_use]
pub fn begin_interaction(inventories: &[Arc<dyn Inventory>]) -> Vec<RwLockReadGuard<'_, ()>> {
    let mut gates = Vec::with_capacity(inventories.len());
    for inventory in inventories {
        inventory.transaction_gates(&mut gates);
    }
    gates.into_iter().map(TransactionGate::interact).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{double::DoubleInventory, inventory::SimpleInventory};

    #[test]
    fn removal_waits_for_commit() -> Result<(), &'static str> {
        let gate = TransactionGate::default();
        let dirty = AtomicBool::new(false);
        std::thread::scope(|scope| {
            let guard = gate.try_transact().ok_or("transaction busy")?;
            scope.spawn(|| {
                gate.mark_removed();
                assert!(dirty.load(Ordering::Relaxed));
            });
            while !gate.is_removed() {
                std::thread::yield_now();
            }
            dirty.store(true, Ordering::Relaxed);
            drop(guard);
            Ok(())
        })
    }

    #[test]
    fn interaction_blocks_transactions_on_both_halves() {
        let halves = [(); 2].map(|()| Arc::new(SimpleInventory::new(1)));
        let double: Arc<dyn Inventory> = DoubleInventory::new(halves[0].clone(), halves[1].clone());
        let inventories = [double];
        let guards = begin_interaction(&inventories);
        assert!(halves.iter().all(|half| half.gate.try_transact().is_none()));
        drop(guards);
        assert!(halves.iter().all(|half| half.gate.try_transact().is_some()));
    }
}
