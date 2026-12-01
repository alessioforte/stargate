//! Test-only key failures for the memory backend.
//!
//! The public account flows must answer the same whether or not an address has
//! an account, even when the store fails on the keys only an existing account
//! touches. A test turns those keys into an unreachable backend while the rest
//! of the store keeps working, which no built-in mechanism can produce.
//!
//! The module exists only with the `test-support` feature, enabled by the
//! `cargo test` builds of the binary through a dev-dependency; no shipped
//! build contains it, and the latch stays empty until a test sets it.

use crate::error::{StoreError, StoreResult};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

static FAILING_SUFFIXES: Mutex<Vec<String>> = Mutex::new(Vec::new());
static FAILED_KEYS: Mutex<Vec<String>> = Mutex::new(Vec::new());
static FAILURES: AtomicUsize = AtomicUsize::new(0);

/// Fail every operation on the keys ending with one of `suffixes`, until
/// [`clear`]. Starts a new latch: earlier failed keys are forgotten.
pub fn fail_keys_ending_with<S: Into<String>>(suffixes: impl IntoIterator<Item = S>) {
    let mut failing = FAILING_SUFFIXES
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    failing.clear();
    failing.extend(suffixes.into_iter().map(Into::into));
    FAILED_KEYS
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .clear();
    FAILURES.store(0, Ordering::Relaxed);
}

/// Stop failing operations and forget what the latch recorded.
pub fn clear() {
    fail_keys_ending_with(std::iter::empty::<String>());
}

/// How many operations the latch has failed since it was set.
pub fn failures() -> usize {
    FAILURES.load(Ordering::Relaxed)
}

/// The keys whose operations the latch has failed, in the order they were
/// tried.
pub fn failed_keys() -> Vec<String> {
    FAILED_KEYS
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .clone()
}

pub(crate) fn check(key: &str) -> StoreResult<()> {
    let failing = FAILING_SUFFIXES
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    if !failing.iter().any(|suffix| key.ends_with(suffix.as_str())) {
        return Ok(());
    }
    drop(failing);

    FAILED_KEYS
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .push(key.to_string());
    FAILURES.fetch_add(1, Ordering::Relaxed);
    Err(StoreError::BackendUnavailable(
        "injected memory store failure".to_string(),
    ))
}
