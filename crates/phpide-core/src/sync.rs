//! Locks that survive a panic elsewhere (step 32.1).
//!
//! A thread that panics while it holds a mutex "poisons" it, and
//! `lock().unwrap()` then panics in every other thread: one failed
//! background task would take the window down with it. The data behind the
//! lock is what the panicking thread left; for the IDE's shared state
//! (logs, queues, flags, caches) that is better than a crash.

use std::sync::{Mutex, MutexGuard, PoisonError};

pub trait Locked<T: ?Sized> {
    /// The guard, even when another thread panicked while holding it.
    fn locked(&self) -> MutexGuard<'_, T>;
}

impl<T: ?Sized> Locked<T> for Mutex<T> {
    fn locked(&self) -> MutexGuard<'_, T> {
        self.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn a_lock_poisoned_by_a_panic_still_opens() {
        let shared = Arc::new(Mutex::new(vec![1]));
        let held = Arc::clone(&shared);
        let _ = std::thread::spawn(move || {
            let mut list = held.lock().unwrap();
            list.push(2);
            panic!("while holding the lock");
        })
        .join();
        assert!(shared.is_poisoned());
        assert_eq!(*shared.locked(), [1, 2]);
    }
}
