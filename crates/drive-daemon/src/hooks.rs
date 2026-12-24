//! Switches for tests. They exist in debug builds only: a leftover variable
//! in the shell of a person never changes what a released daemon does, and a
//! released daemon does not even hold their names.

/// The value of a test switch, and nothing in a release.
#[macro_export]
macro_rules! hook {
    ($name:literal) => {{
        #[cfg(debug_assertions)]
        let value: Option<String> = std::env::var($name).ok();
        #[cfg(not(debug_assertions))]
        let value: Option<String> = None;
        value
    }};
}

/// Holds a thread that has said how its work ended and is not gone yet.
pub fn linger() {
    if let Some(ms) = crate::hook!("DRIVE_TEST_LINGER_MS").and_then(|v| v.parse().ok()) {
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }
}

/// Notes that some work in the background is done, in the file that
/// `DRIVE_TEST_ROUNDS` names, so that a test can tell work that left
/// something alone from work that never ran.
pub fn done(what: &str) {
    if let Some(file) = crate::hook!("DRIVE_TEST_ROUNDS") {
        use std::io::Write;
        let file = std::fs::File::options()
            .create(true)
            .append(true)
            .open(file);
        let _ = file.and_then(|mut f| f.write_all(format!("{what}\n").as_bytes()));
    }
}
