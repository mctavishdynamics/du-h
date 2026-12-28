//! The transfer daemon of the drive and its local interface. The daemon
//! owns the device keys, the transfer journal and every job; the CLI and
//! the GUI are its clients over the local socket.

pub use drive_archive::Id;

pub mod access;
pub mod account;
pub mod autostart;
mod batch;
mod compare;
#[cfg(target_os = "linux")]
pub mod convert;
pub mod daemon;
pub mod decoder;
pub mod drill;
mod early;
pub mod events;
pub mod extract;
mod fetches;
pub mod files;
pub mod hardware;
mod held;
pub mod hooks;
mod hosting;
mod index;
pub mod ipc;
pub mod journal;
pub mod kept;
pub mod keyring;
pub mod keystore;
mod lent;
pub mod maintenance;
pub mod media;
mod moves;
mod notify;
mod old;
pub mod paths;
pub mod pdf;
pub mod place;
pub mod player;
pub mod profile;
pub mod proxy;
pub mod raw;
mod recovered;
pub mod reel;
mod restored;
mod ring;
pub mod routing;
pub mod schedule;
pub(crate) mod screen;
pub mod scrub;
mod shared;
pub mod text;
pub mod verifying;
mod worker;
