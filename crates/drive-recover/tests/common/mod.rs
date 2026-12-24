//! Time in the tests of the reader. `scripts/conformance.sh` finds a sleep in
//! any other place.
#![allow(dead_code)]

use std::time::{Duration, Instant};

/// Waits until something is so.
#[track_caller]
pub fn until(what: &str, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(60);
    while !done() {
        assert!(Instant::now() < end, "never: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Lets time pass that is itself part of a test: what a slow server takes.
pub fn lasts(time: Duration) {
    std::thread::sleep(time);
}
