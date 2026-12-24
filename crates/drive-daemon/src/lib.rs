//! The transfer daemon of the drive and its local interface. The daemon
//! owns the device keys, the transfer journal and every job; the CLI and
//! the GUI are its clients over the local socket.

pub use drive_archive::Id;

pub mod access;
pub mod account;
mod batch;
mod compare;
pub mod daemon;
mod early;
pub mod extract;
pub mod hardware;
mod held;
pub mod hooks;
mod index;
pub mod ipc;
pub mod journal;
pub mod kept;
pub mod keyring;
pub mod keystore;
pub mod maintenance;
pub mod media;
mod notify;
mod old;
pub mod paths;
pub mod pdf;
pub mod place;
pub mod player;
pub mod proxy;
pub mod raw;
mod recovered;
mod restored;
pub mod routing;
pub mod schedule;
pub mod scrub;
pub mod text;
mod worker;
