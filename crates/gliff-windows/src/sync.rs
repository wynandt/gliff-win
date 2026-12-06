//! Mutex locking that recovers from poison.

use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::PoisonError;

/// Locks `mutex`, recovering the inner value if a thread panicked while
/// holding it so a poisoned lock neither panics nor silently drops work.
pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    #[allow(
        clippy::disallowed_methods,
        reason = "the single workspace entry point for poison-recovering Mutex::lock"
    )]
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::Mutex;

    use super::lock;

    #[test]
    fn recovers_the_inner_value_when_poisoned() {
        let mutex = Arc::new(Mutex::new(1u32));
        let clone = Arc::clone(&mutex);
        let joined = std::thread::spawn(move || {
            let mut guard = lock(&clone);
            *guard = 2;
            panic!("poison the lock");
        })
        .join();
        assert!(joined.is_err());
        assert!(mutex.is_poisoned());
        assert_eq!(*lock(&mutex), 2);
    }
}
