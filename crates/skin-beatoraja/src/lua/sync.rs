//! No guard is held across a call into Lua or a re-entry from Lua into the
//! host, and a field is never borrowed twice at once.

use std::sync::{Mutex, MutexGuard, PoisonError};

#[derive(Debug, Default)]
pub(crate) struct SyncCell<T: Copy>(Mutex<T>);

impl<T: Copy> SyncCell<T> {
    pub(crate) const fn new(v: T) -> Self {
        Self(Mutex::new(v))
    }

    pub(crate) fn get(&self) -> T {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn set(&self, v: T) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = v;
    }

    pub(crate) fn replace(&self, v: T) -> T {
        std::mem::replace(
            &mut *self.0.lock().unwrap_or_else(PoisonError::into_inner),
            v,
        )
    }
}

impl<T: Copy + Default> SyncCell<T> {
    pub(crate) fn take(&self) -> T {
        self.replace(T::default())
    }
}

#[derive(Debug, Default)]
pub(crate) struct SyncRefCell<T>(Mutex<T>);

impl<T> SyncRefCell<T> {
    pub(crate) const fn new(v: T) -> Self {
        Self(Mutex::new(v))
    }

    pub(crate) fn borrow(&self) -> MutexGuard<'_, T> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn borrow_mut(&self) -> MutexGuard<'_, T> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn replace(&self, v: T) -> T {
        std::mem::replace(&mut *self.borrow_mut(), v)
    }
}

impl<T: Default> SyncRefCell<T> {
    pub(crate) fn take(&self) -> T {
        self.replace(T::default())
    }
}
