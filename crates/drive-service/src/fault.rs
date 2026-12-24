//! Fault points for the crash tests of the fault matrix. A test names the
//! points in `DRIVE_FAULT_POINTS`; the process exits at once when it
//! reaches one, as a killed process does. Production never sets it.

use std::sync::OnceLock;

fn points() -> &'static Vec<String> {
    static POINTS: OnceLock<Vec<String>> = OnceLock::new();
    POINTS.get_or_init(|| {
        std::env::var("DRIVE_FAULT_POINTS")
            .unwrap_or_default()
            .split(',')
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect()
    })
}

/// True when the test armed `name`, for a fault that is not a crash.
pub fn armed(name: &str) -> bool {
    points().iter().any(|p| p == name)
}

/// Panics the first time, when the test armed `name`.
pub fn panic_once(name: &str) {
    static DONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if armed(name) && !DONE.swap(true, std::sync::atomic::Ordering::SeqCst) {
        panic!("fault point {name}");
    }
}

/// Exits the process with status 86 when the test armed `name`.
pub fn point(name: &str) {
    if armed(name) {
        eprintln!("fault point {name}: exiting");
        std::process::exit(86);
    }
}

/// Waits three seconds when the test armed `name`, so that it can act then.
pub async fn pause(name: &str) {
    if armed(name) {
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
    }
}
