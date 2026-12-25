//! The waits of these tests. `scripts/conformance.sh` finds a sleep in any
//! other place.
#![allow(dead_code)]

use std::time::{Duration, Instant};

/// Waits until something is so. A busy computer takes its time, and a wait
/// that succeeds ends at once.
#[track_caller]
pub fn until(what: &str, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(90);
    while !done() {
        assert!(Instant::now() < end, "never: {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Lets time pass that is itself part of a test, such as the time for which
/// a file must rest before it is sent. It is no wait for something to happen.
pub fn lasts(time: Duration) {
    std::thread::sleep(time);
}
