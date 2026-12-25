//! The waiting of these tests, by the same rule as that of the service: a
//! test waits for a state, and time passes only where it is part of the test.
//! `scripts/conformance.sh` finds a sleep in any other place.
#![allow(dead_code)]

use std::time::{Duration, Instant};

/// Waits until something is so.
#[track_caller]
pub fn until(what: &str, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(90);
    while !done() {
        assert!(Instant::now() < end, "never: {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Lets time pass that is itself part of a test, such as what a slow server
/// takes. It is no wait for something to happen, nor a proof that nothing did.
pub fn lasts(time: Duration) {
    std::thread::sleep(time);
}
