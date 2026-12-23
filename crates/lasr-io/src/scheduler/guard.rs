//! The lock of the scheduler's state, which lets the state be changed only
//! where a panic is caught (EN-43, D130): whoever holds it can read the
//! state, and changes it through [`Held::change`]. The compiler refuses any
//! other way, since the lock itself is private to this module.

use std::any::Any;
use std::ops::Deref;
use std::panic::{self, AssertUnwindSafe};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError, TryLockError};
use std::time::Duration;

/// A state behind a lock. A lock that a panic poisoned, which only one that
/// read the state can do, is taken all the same.
pub(crate) struct Guarded<S>(Mutex<S>);

/// The lock held.
pub(crate) struct Held<'a, S>(MutexGuard<'a, S>);

impl<S> Guarded<S> {
    pub(crate) fn new(state: S) -> Self {
        Self(Mutex::new(state))
    }

    pub(crate) fn lock(&self) -> Held<'_, S> {
        Held(self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// The lock, unless a thread holds it.
    pub(crate) fn try_lock(&self) -> Option<Held<'_, S>> {
        match self.0.try_lock() {
            Ok(state) => Some(Held(state)),
            Err(TryLockError::Poisoned(poisoned)) => Some(Held(poisoned.into_inner())),
            Err(TryLockError::WouldBlock) => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn is_poisoned(&self) -> bool {
        self.0.is_poisoned()
    }
}

impl<S> Held<'_, S> {
    /// Runs `change` on the state: what it returned, or the payload of its
    /// panic, which may have left the state half changed. A caller that drops
    /// the payload swallows the panic, and the run goes on with that state:
    /// only `Shared::guarded`, which cancels the run, calls this.
    pub(crate) fn change<T>(
        &mut self,
        change: impl FnOnce(&mut S) -> T,
    ) -> Result<T, Box<dyn Any + Send>> {
        panic::catch_unwind(AssertUnwindSafe(|| change(&mut self.0)))
    }

    /// Lets the lock go until `wake` is notified, or for `timeout` at most.
    pub(crate) fn wait(self, wake: &Condvar, timeout: Option<Duration>) -> Self {
        Self(match timeout {
            Some(timeout) => {
                wake.wait_timeout(self.0, timeout)
                    .unwrap_or_else(PoisonError::into_inner)
                    .0
            }
            None => wake.wait(self.0).unwrap_or_else(PoisonError::into_inner),
        })
    }
}

impl<S> Deref for Held<'_, S> {
    type Target = S;

    fn deref(&self) -> &S {
        &self.0
    }
}
