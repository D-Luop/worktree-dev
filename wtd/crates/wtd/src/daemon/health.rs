//! The daemon's own health: its memory (logged, shown in `wtd top`, and past a limit it sheds optional
//! work), a heartbeat file that tells the next start whether this one ended cleanly, and a panic hook.
//!
//! An allocation failure aborts the process without unwinding, so nothing runs at the moment of the
//! crash: the heartbeat left behind is what reveals it.

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::{now, Daemon};
use crate::{paths, sys};

const EVERY: Duration = Duration::from_secs(30);
const LOG_EVERY: i64 = 600;
/// Past this the daemon stops disk scans and samples resources less often…
pub const HIGH_MB: u64 = 512;
/// …until it is back under this.
const OK_MB: u64 = 384;
const TAIL_BYTES: u64 = 4096;
const TAIL_LINES: usize = 20;

#[derive(Default)]
pub struct Health {
    pub private_mb: AtomicU64,
    pub shedding: AtomicBool,
}

impl Health {
    pub fn shedding(&self) -> bool {
        self.shedding.load(Ordering::Relaxed)
    }
}

/// What the tray shows after a crash.
#[derive(Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Crash {
    /// When the next daemon found it.
    pub ts: i64,
    /// The dead daemon's last heartbeat.
    pub last_beat: i64,
    pub tail: Vec<String>,
}

fn alive_file(dev: &Path) -> PathBuf {
    paths::state_dir(dev).join("daemon.alive")
}

pub fn crash_file(dev: &Path) -> PathBuf {
    paths::state_dir(dev).join("daemon-crashed.json")
}

fn shed(mb: u64, was: bool) -> bool {
    if mb >= HIGH_MB {
        true
    } else if mb < OK_MB {
        false
    } else {
        was
    }
}

/// How the previous daemon ended, when it didn't exit cleanly.
#[derive(Debug, PartialEq)]
pub struct Unclean {
    /// Its last heartbeat, unix seconds.
    pub last_beat: i64,
    /// It went down with the machine (logoff, shutdown, power loss), not by itself.
    pub rebooted: bool,
}

/// The previous daemon ended without a clean exit if its heartbeat is still there. A crash (it last
/// beat after this boot) is recorded for the tray. None after a clean exit, or on a first start.
pub fn previous_exit(dev: &Path, booted_at: i64) -> Option<Unclean> {
    let beat = std::fs::read_to_string(alive_file(dev)).ok()?;
    let last_beat = beat.split_whitespace().nth(1).and_then(|t| t.parse().ok()).unwrap_or(0);
    let rebooted = last_beat < booted_at;
    if !rebooted {
        let tail = log_tail(&paths::state_dir(dev).join("daemon.log"));
        let c = Crash { ts: now(), last_beat, tail };
        let _ = std::fs::write(crash_file(dev), serde_json::to_string_pretty(&c).unwrap_or_default());
    }
    let _ = std::fs::remove_file(alive_file(dev));
    Some(Unclean { last_beat, rebooted })
}

fn log_tail(log: &Path) -> Vec<String> {
    let mut text = String::new();
    if let Ok(mut f) = std::fs::File::open(log) {
        let len = f.metadata().map(|m| m.len()).unwrap_or(0);
        let _ = f.seek(SeekFrom::Start(len.saturating_sub(TAIL_BYTES)));
        let mut b = vec![];
        let _ = f.read_to_end(&mut b);
        text = String::from_utf8_lossy(&b).into_owned();
    }
    let lines: Vec<String> = text.lines().filter(|l| !l.trim().is_empty()).map(String::from).collect();
    lines[lines.len().saturating_sub(TAIL_LINES)..].to_vec()
}

fn beat(dev: &Path, mb: u64) {
    let _ = std::fs::write(alive_file(dev), format!("{} {} {mb}\n", std::process::id(), now()));
}

/// The daemon is exiting on purpose.
pub fn clean_exit(dev: &Path) {
    let _ = std::fs::remove_file(alive_file(dev));
}

/// Log panics with a backtrace (daemon.log is stderr). A panicking task ends; the daemon goes on.
pub fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let thread = std::thread::current();
        eprintln!("[{}] panic in {}: {info}\n{}", now(), thread.name().unwrap_or("?"), std::backtrace::Backtrace::force_capture());
    }));
}

pub(super) async fn run(d: Arc<Daemon>) {
    let mut t = tokio::time::interval(EVERY);
    let mut logged = 0i64;
    loop {
        t.tick().await;
        let mb = sys::own_private_bytes() >> 20;
        d.health.private_mb.store(mb, Ordering::Relaxed);
        let was = d.health.shedding();
        let on = shed(mb, was);
        d.health.shedding.store(on, Ordering::Relaxed);
        let (sessions, subs) = {
            let inner = d.lock();
            (inner.sessions.len(), inner.metrics_subs)
        };
        if on != was || now() - logged >= LOG_EVERY {
            logged = now();
            let note = match (was, on) {
                (false, true) => format!(" — over {HIGH_MB} MB: pausing disk scans, sampling less"),
                (true, false) => " — back to normal".to_string(),
                _ => String::new(),
            };
            eprintln!("[{}] memory: {mb} MB private, {sessions} session(s), {subs} metrics subscriber(s){note}", now());
        }
        beat(&d.dev, mb);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sheds_above_the_limit_until_well_below_it() {
        assert!(!shed(100, false));
        assert!(shed(HIGH_MB, false));
        assert!(shed(OK_MB + 1, true), "holds between the two");
        assert!(!shed(OK_MB + 1, false));
        assert!(!shed(OK_MB - 1, true));
    }

    #[test]
    fn a_left_heartbeat_is_a_crash_with_the_log_tail() {
        let t = std::env::temp_dir().join(format!("wtd-health-{}", std::process::id()));
        let state = paths::state_dir(&t);
        std::fs::create_dir_all(&state).unwrap();
        assert_eq!(previous_exit(&t, 0), None, "first start");
        let log: String = (0..30).map(|i| format!("line {i}\n")).collect::<String>() + "memory allocation of 1048576 bytes failed\n";
        std::fs::write(state.join("daemon.log"), log).unwrap();
        beat(&t, 42);
        assert!(previous_exit(&t, 0).is_some_and(|u| u.last_beat > 0 && !u.rebooted));
        let c: Crash = serde_json::from_str(&std::fs::read_to_string(crash_file(&t)).unwrap()).unwrap();
        assert_eq!(c.tail.len(), TAIL_LINES);
        assert_eq!(c.tail.last().unwrap(), "memory allocation of 1048576 bytes failed");
        assert_eq!(previous_exit(&t, 0), None, "found once");
        beat(&t, 1);
        clean_exit(&t);
        assert_eq!(previous_exit(&t, 0), None, "a clean exit is no crash");
        std::fs::remove_file(crash_file(&t)).unwrap();
        beat(&t, 1);
        assert!(previous_exit(&t, now() + 60).is_some_and(|u| u.rebooted), "beat before this boot");
        assert!(!crash_file(&t).exists(), "a reboot is no crash");
        std::fs::remove_dir_all(&t).ok();
    }
}
