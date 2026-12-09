//! Locks a panicked holder leaves usable: each guard here is taken whether or not the lock is poisoned.

use std::sync::{Mutex, MutexGuard, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};

/// `mutex.lock()` with a poisoned lock's guard taken as it is.
pub trait Relock<T: ?Sized> {
    fn relock(&self) -> MutexGuard<'_, T>;
}

impl<T: ?Sized> Relock<T> for Mutex<T> {
    fn relock(&self) -> MutexGuard<'_, T> {
        self.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// `lock.read()` and `lock.write()` with a poisoned lock's guard taken as it is.
pub trait RelockRw<T: ?Sized> {
    fn reread(&self) -> RwLockReadGuard<'_, T>;
    fn rewrite(&self) -> RwLockWriteGuard<'_, T>;
}

impl<T: ?Sized> RelockRw<T> for RwLock<T> {
    fn reread(&self) -> RwLockReadGuard<'_, T> {
        self.read().unwrap_or_else(PoisonError::into_inner)
    }

    fn rewrite(&self) -> RwLockWriteGuard<'_, T> {
        self.write().unwrap_or_else(PoisonError::into_inner)
    }
}
