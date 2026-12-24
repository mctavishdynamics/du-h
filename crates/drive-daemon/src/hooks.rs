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
