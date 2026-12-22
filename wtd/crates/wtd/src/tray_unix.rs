//! The tray icon is Windows-only. Elsewhere the VS Code panel, `wtd tui` and the CLI do its job, and
//! systemd (or `wtd daemon start`) keeps the daemon up.

use std::path::Path;

use anyhow::{bail, Result};

pub fn main(_args: &[String]) -> Result<i32> {
    bail!("the tray icon is Windows-only — use the VS Code panel, `wtd tui` or `wtd daemon start|stop`")
}
pub(crate) fn is_running() -> bool {
    false
}
pub(crate) fn quit() {}
pub fn ensure() {}
pub fn start_at_logon() -> bool {
    false
}
pub fn refresh_start_at_logon() {}
pub fn refresh_start_at_logon_in(_bin: &Path) {}
pub fn remove_start_at_logon() {}
