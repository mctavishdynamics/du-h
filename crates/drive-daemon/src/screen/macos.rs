//! The session of macOS tells when its screen locks and opens.

use std::sync::Arc;

use crate::daemon::Daemon;

use super::BY_SCREEN;
use drive_system::macos::screen::{locked, Watch};

pub const COUNT: usize = 1;
pub type Open = Watch;

/// It ends with the value.
pub fn close(w: Watch) {
    drop(w);
}

pub fn is_open(_: &Watch) -> bool {
    true
}

/// Asks first how the screen is, and is told of every change after it.
pub fn watch(daemon: &Arc<Daemon>, turn: u64) {
    let weak = Arc::downgrade(daemon);
    let watch = Watch::new(move |locked| {
        // Another thread, because a lock waits for the work that it ends.
        let Some(d) = weak.upgrade() else { return };
        if locked {
            d.screen_locked(BY_SCREEN);
        }
        d.note_screen(0, turn, Some(locked));
    });
    let now = match watch {
        Ok(w) => {
            if !daemon.keep_open(turn, w) {
                return;
            }
            locked()
        }
        Err(e) => {
            eprintln!("nothing tells of the screen lock: {e}");
            None
        }
    };
    daemon.note_screen(0, turn, now);
}
