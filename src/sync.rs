//! The few places where Rattle's `std` and Rust's differ in signature.
//!
//! In Rattle a panic aborts, so locks can't be poisoned, and `Mutex::lock`
//! returns the guard itself. In Rust it returns a `Result`. The Bazel build
//! turns on the `rattle` feature, which picks the Rattle spelling.

use std::sync::{Mutex, MutexGuard};

#[cfg(feature = "rattle")]
pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock()
}

#[cfg(not(feature = "rattle"))]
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
