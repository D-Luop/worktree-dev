//! Hosted sessions survive a daemon restart. Each agent session the daemon hosts is booked in
//! `state/hosted.json`; it leaves the book when it ends while the daemon runs. So whatever is still
//! booked at the next start ended with the daemon (a crash, a restart from the tray, or a logoff or
//! reboot, which ends the sessions just before the daemon), and is hosted
//! again through `wtd agent … --detach`, which resumes its conversation (`--resume <id>`, or
//! `codex resume --last`). A plain `wtd daemon stop` empties the book first.
//!
//! A session that ends some other way without the user ending it is kept as lost: the roster still
//! lists it under Active until it is reopened or dismissed.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use wtd_core::model::{Platform, Worktree};
use wtd_core::status::Status;

use super::{now, Daemon, Inner};
use crate::{paths, sys, wt};

/// A session revived this many times that never ran `STABLE` seconds is crashing the daemon: stop.
const MAX_ATTEMPTS: u32 = 3;
const STABLE: i64 = 600;
const SETTLE: Duration = Duration::from_secs(2);
const STAGGER: Duration = Duration::from_secs(2);
/// The exit code Windows gives the processes it ends at logoff or shutdown (DBG_TERMINATE_PROCESS).
const ENDED_AT_LOGOFF: u32 = 0x4001_0004;

/// A session that ended this way went down with the machine, not by itself.
pub(super) fn with_the_system(code: i32) -> bool {
    code as u32 == ENDED_AT_LOGOFF || sys::system_shutting_down()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub kind: String,
    /// `default`, a Claude account, or `codex:<name>`.
    pub account: String,
    pub program: String,
    #[serde(default)]
    pub platform: Platform,
    /// The conversation it resumes (`--resume`), as `agent` recorded it.
    #[serde(default)]
    pub session_id: Option<String>,
    pub since: i64,
    /// Times in a row it was revived.
    #[serde(default)]
    pub attempts: u32,
}

#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Book {
    /// worktree id → its running session
    #[serde(default)]
    pub hosted: BTreeMap<String, Entry>,
    /// worktree id → when its session was lost
    #[serde(default)]
    pub lost: BTreeMap<String, i64>,
}

fn book_file(dev: &Path) -> PathBuf {
    paths::state_dir(dev).join("hosted.json")
}

impl Book {
    pub fn load(dev: &Path) -> Book {
        std::fs::read_to_string(book_file(dev)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }

    pub fn save(&self, dev: &Path) -> std::io::Result<()> {
        let p = book_file(dev);
        std::fs::create_dir_all(paths::state_dir(dev))?;
        let tmp = p.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(self)?)?;
        std::fs::rename(tmp, p)
    }
}

#[derive(Default)]
pub(super) struct State {
    pub book: Book,
    /// Being hosted again right now.
    resuming: HashSet<String>,
    /// worktree id → when its session was hosted again
    pub resumed: HashMap<String, i64>,
    /// Sessions the user is ending.
    stopping: HashSet<String>,
    /// The daemon is exiting: what ends now ends with it.
    closing: bool,
}

#[derive(Debug, PartialEq)]
pub enum Plan {
    Resume,
    /// Show it as lost: reviving it again would likely crash the daemon again.
    Lost,
    /// Forget it: the worktree is gone or parked.
    Drop,
}

/// What to do at start with a session that ended with the daemon, which last beat at `died_at`.
pub fn decide(e: &Entry, wt: Option<&Worktree>, died_at: i64) -> Plan {
    match wt {
        None => Plan::Drop,
        Some(w) if w.status == Status::Hold || w.live => Plan::Drop,
        _ if e.attempts >= MAX_ATTEMPTS && died_at - e.since < STABLE => Plan::Lost,
        _ => Plan::Resume,
    }
}

fn save(dev: &Path, s: &State) {
    if let Err(e) = s.book.save(dev) {
        eprintln!("[{}] saving hosted.json: {e}", now());
    }
}

fn session_id(dev: &Path, id: &str) -> Option<String> {
    let (slug, name) = id.split_once('/')?;
    wt::read_state(dev, "session-ids", &wt::session_key(&wt::session_name(slug, name)))
}

/// A session is hosted: book it. Call with the lock held.
pub(super) fn hosted(dev: &Path, inner: &mut Inner, id: &str, kind: &str, account: Option<&str>, program: Option<&str>) {
    let s = &mut inner.revive;
    s.book.lost.remove(id);
    if kind != "agent" {
        return;
    }
    let attempts = if s.resuming.remove(id) {
        s.resumed.insert(id.into(), now());
        s.book.hosted.get(id).map_or(0, |e| e.attempts) + 1
    } else {
        0
    };
    let platform = inner.worktrees.get(id).map(|w| w.platform.clone()).unwrap_or_default();
    let e = Entry {
        kind: kind.into(),
        account: account.unwrap_or("default").into(),
        program: program.unwrap_or("claude").into(),
        platform,
        session_id: session_id(dev, id),
        since: now(),
        attempts,
    };
    inner.revive.book.hosted.insert(id.into(), e);
    save(dev, &inner.revive);
}

/// A `wtd run` session came up in a terminal: it isn't lost any more.
pub(super) fn found(dev: &Path, inner: &mut Inner, id: &str) {
    if inner.revive.book.lost.remove(id).is_some() {
        save(dev, &inner.revive);
    }
}

/// The user is ending the worktree's sessions (or dismissing a lost one).
pub(super) fn stopping(dev: &Path, inner: &mut Inner, id: &str) {
    inner.revive.stopping.insert(id.into());
    if inner.revive.book.lost.remove(id).is_some() {
        save(dev, &inner.revive);
    }
}

/// A hosted session ended while the daemon runs. `system`: the machine is logging off or shutting
/// down, and the daemon goes next: the session stays booked, to come back at the next logon.
pub(super) fn ended(dev: &Path, inner: &mut Inner, id: &str, code: i32, system: bool) {
    let s = &mut inner.revive;
    if system && !s.closing {
        eprintln!("[{}] the system is logging off or shutting down: hosted sessions will resume at the next start", now());
        s.closing = true;
    }
    if s.closing {
        return;
    }
    let on_purpose = s.stopping.remove(id);
    s.resumed.remove(id);
    if s.book.hosted.remove(id).is_some() && !on_purpose && code != 0 {
        eprintln!("[{}] {id}: its session ended unexpectedly ({code}); kept as lost", now());
        s.book.lost.insert(id.into(), now());
    }
    save(dev, &inner.revive);
}

/// The daemon is about to exit. A restart keeps the book, so its sessions come back.
pub(super) fn closing(dev: &Path, inner: &mut Inner, restart: bool) {
    inner.revive.closing = true;
    if !restart {
        inner.revive.book.hosted.clear();
    }
    save(dev, &inner.revive);
}

/// Host again what ended with the previous daemon. `died_at`: its last heartbeat (now, for a restart).
pub(super) async fn run(d: Arc<Daemon>, died_at: i64) {
    tokio::time::sleep(SETTLE).await;
    let todo: Vec<(String, Entry)> = {
        let mut inner = d.lock();
        let booked = std::mem::take(&mut inner.revive.book.hosted);
        let mut todo = vec![];
        for (id, e) in booked {
            match decide(&e, inner.worktrees.get(&id), died_at) {
                Plan::Resume => {
                    inner.revive.resuming.insert(id.clone());
                    inner.revive.book.hosted.insert(id.clone(), e.clone());
                    todo.push((id, e));
                }
                Plan::Lost => {
                    eprintln!("[{}] {id}: not resumed (revived {} times, each time the daemon went down soon after)", now(), e.attempts);
                    inner.revive.book.lost.insert(id.clone(), now());
                    d.refresh_liveness(&mut inner, &id);
                }
                Plan::Drop => {}
            }
        }
        save(&d.dev, &inner.revive);
        todo
    };
    for (i, (id, e)) in todo.into_iter().enumerate() {
        if i > 0 {
            tokio::time::sleep(STAGGER).await;
        }
        let (dev, wt) = (d.dev.clone(), id.clone());
        let res = tokio::task::spawn_blocking(move || rehost(&dev, &wt, &e)).await.unwrap_or_else(|e| Err(e.to_string()));
        let mut inner = d.lock();
        match res {
            Ok(()) => eprintln!("[{}] resumed {id}", now()),
            Err(why) => {
                eprintln!("[{}] resuming {id} failed: {why}", now());
                inner.revive.resuming.remove(&id);
                // it may be up after all (opened by hand meanwhile)
                if !inner.sessions.values().any(|s| s.wt == id && s.hosted.is_some()) {
                    inner.revive.book.hosted.remove(&id);
                    inner.revive.book.lost.insert(id.clone(), now());
                }
                save(&d.dev, &inner.revive);
            }
        }
        d.refresh_liveness(&mut inner, &id);
    }
}

fn rehost(dev: &Path, id: &str, e: &Entry) -> Result<(), String> {
    let (slug, name) = id.split_once('/').ok_or("not a <slug>/<name> id")?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut cmd = Command::new(exe);
    cmd.args(["agent", slug, name, "--detach", "--any-account", "--account", &e.account]).current_dir(dev).stdin(Stdio::null());
    let out = sys::no_window(&mut cmd).output().map_err(|e| e.to_string())?;
    if out.status.success() {
        return Ok(());
    }
    let text = String::from_utf8_lossy(&out.stderr).trim().to_string();
    Err(if text.is_empty() { String::from_utf8_lossy(&out.stdout).trim().to_string() } else { text })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(since: i64, attempts: u32) -> Entry {
        Entry { kind: "agent".into(), account: "default".into(), program: "claude".into(), platform: Platform::default(), session_id: Some("abc".into()), since, attempts }
    }

    #[test]
    fn resumes_what_ended_with_the_daemon_but_not_a_crash_loop() {
        let w = Worktree { id: "r/a".into(), ..Default::default() };
        assert_eq!(decide(&entry(1000, 0), Some(&w), 5000), Plan::Resume);
        assert_eq!(decide(&entry(1000, 0), None, 5000), Plan::Drop, "worktree gone");
        assert_eq!(decide(&entry(1000, 0), Some(&Worktree { status: Status::Hold, ..w.clone() }), 5000), Plan::Drop);
        assert_eq!(decide(&entry(1000, 0), Some(&Worktree { live: true, ..w.clone() }), 5000), Plan::Drop, "already open in a terminal");
        assert_eq!(decide(&entry(4900, MAX_ATTEMPTS), Some(&w), 5000), Plan::Lost);
        assert_eq!(decide(&entry(1000, MAX_ATTEMPTS), Some(&w), 5000), Plan::Resume, "it ran a good while that time");
    }

    #[test]
    fn the_book_keeps_running_sessions_and_forgets_ones_ended_on_purpose() {
        let t = std::env::temp_dir().join(format!("wtd-revive-{}", std::process::id()));
        std::fs::create_dir_all(paths::state_dir(&t)).unwrap();
        let mut inner = Inner::default();
        hosted(&t, &mut inner, "r/a", "agent", Some("work"), Some("claude"));
        hosted(&t, &mut inner, "r/b", "agent", None, Some("codex"));
        hosted(&t, &mut inner, "r/c", "agent", None, None);
        hosted(&t, &mut inner, "r/rev", "review", None, None);
        let b = Book::load(&t);
        assert_eq!(b.hosted.keys().collect::<Vec<_>>(), ["r/a", "r/b", "r/c"]);
        assert_eq!((b.hosted["r/a"].account.as_str(), b.hosted["r/b"].program.as_str()), ("work", "codex"));

        stopping(&t, &mut inner, "r/a");
        ended(&t, &mut inner, "r/a", 1, false);
        ended(&t, &mut inner, "r/b", 0, false);
        ended(&t, &mut inner, "r/c", -1073741819, false);
        let b = Book::load(&t);
        assert!(b.hosted.is_empty());
        assert_eq!(b.lost.keys().collect::<Vec<_>>(), ["r/c"], "only the one nobody ended");

        hosted(&t, &mut inner, "r/c", "agent", None, None);
        assert!(Book::load(&t).lost.is_empty(), "reopened");

        closing(&t, &mut inner, true);
        ended(&t, &mut inner, "r/c", 1, false);
        assert_eq!(Book::load(&t).hosted.keys().collect::<Vec<_>>(), ["r/c"], "a restart keeps it");
        inner.revive.closing = false;
        closing(&t, &mut inner, false);
        assert!(Book::load(&t).hosted.is_empty(), "a stop doesn't");
        std::fs::remove_dir_all(&t).ok();
    }

    #[test]
    fn a_logoff_keeps_the_sessions_booked() {
        let t = std::env::temp_dir().join(format!("wtd-revive-off-{}", std::process::id()));
        let mut inner = Inner::default();
        hosted(&t, &mut inner, "r/a", "agent", None, None);
        hosted(&t, &mut inner, "r/b", "agent", None, None);
        assert!(with_the_system(1073807364));
        ended(&t, &mut inner, "r/a", 1073807364, true);
        ended(&t, &mut inner, "r/b", 1, false); // later ones too: the daemon is going down
        let b = Book::load(&t);
        assert_eq!(b.hosted.keys().collect::<Vec<_>>(), ["r/a", "r/b"]);
        assert!(b.lost.is_empty());
        std::fs::remove_dir_all(&t).ok();
    }

    #[test]
    fn a_revived_session_counts_its_attempts() {
        let t = std::env::temp_dir().join(format!("wtd-revive-n-{}", std::process::id()));
        let mut inner = Inner::default();
        inner.revive.book.hosted.insert("r/a".into(), entry(0, 2));
        inner.revive.resuming.insert("r/a".into());
        hosted(&t, &mut inner, "r/a", "agent", None, None);
        assert_eq!(inner.revive.book.hosted["r/a"].attempts, 3);
        assert!(inner.revive.resumed.contains_key("r/a"));
        hosted(&t, &mut inner, "r/a", "agent", None, None);
        assert_eq!(inner.revive.book.hosted["r/a"].attempts, 0, "opened by hand");
        std::fs::remove_dir_all(&t).ok();
    }
}
