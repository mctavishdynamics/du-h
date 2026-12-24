//! The place of the mount on a system that has none. The interface is the
//! one of Linux, so that its users need no case of their own: nothing can be
//! mounted, and every try says why.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::Vault;

/// What a person reads who asks for a mount.
pub fn missing() -> String {
    format!(
        "a vault cannot be mounted on {}: that needs a driver, which Drive does not install. \
         Open files from the window instead",
        drive_system::NAME
    )
}

pub struct Desk(());

impl Desk {
    pub fn open(_: Arc<dyn Vault>, _: &Path) -> Result<Arc<Self>, String> {
        Ok(Arc::new(Self(())))
    }

    pub fn has_work(_: &Path) -> bool {
        false
    }

    pub fn staged(&self) -> usize {
        0
    }

    pub fn dir(&self) -> Option<PathBuf> {
        None
    }

    pub fn tick(&self) -> bool {
        false
    }

    pub fn mount(&self, _: &Path, _: &Path, _: &Path, _: bool) -> Result<(), String> {
        Err(missing())
    }

    pub fn unmount(&self) -> Result<(), String> {
        Ok(())
    }

    pub fn close(&self) -> Result<(), String> {
        Ok(())
    }
}

pub mod helper {
    use std::path::Path;

    pub fn become_helper(_: &Path, _: &Path, _: bool) -> String {
        super::missing()
    }

    pub fn touches_ours(_: &Path) -> bool {
        false
    }

    pub fn clean_dead(_: &Path) -> Result<(), String> {
        Ok(())
    }
}
