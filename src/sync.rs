//! Locks and the clock.

use std::sync::{Mutex, MutexGuard};

/// Locks `mutex`. In a `.rs` file Rattle's `Mutex::lock` gives a `Result`, as
/// Rust's does, but never an `Err`, since a panic there aborts.
pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // A panic elsewhere can't leave our data half-written in a way that
    // matters here, so a poisoned lock is still usable.
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

/// Seconds since the Unix epoch, or 0 if the clock is before it.
pub fn now_seconds() -> u64 {
    match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        Ok(elapsed) => elapsed.as_secs(),
        Err(_) => 0,
    }
}
