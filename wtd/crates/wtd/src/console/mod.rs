//! The terminal `wtd attach` / `wtd host` runs in: its size, raw mode, and byte-exact reads and writes.

#[cfg(windows)]
#[path = "windows.rs"]
mod imp;
#[cfg(unix)]
#[path = "unix.rs"]
mod imp;

pub use imp::*;
