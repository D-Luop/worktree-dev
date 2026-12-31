//! The tray flyout's update line: what it says, and the work behind it (drawn by flyout.rs).
//!
//! An installed WorkTreeDev is checked and downloaded by its daemon, and `tray::UPDATE` mirrors that. A
//! side-by-side install has no such daemon part: it is checked from here and updated with `wtd update setup`,
//! which also covers the installs in WSL and ends this tray to start the new one. That command writes to a
//! file rather than a pipe, so it outlives us, and the new tray can tell how it went.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use serde_json::Value;

use crate::updater;

/// Opening the flyout looks for a new version when the last look is older than this.
const FRESH_SECS: i64 = 10 * 60;

/// What is going on here, beyond what the status says.
#[derive(Clone, Default, PartialEq, Debug)]
pub enum Now {
    #[default]
    Idle,
    Checking,
    Updating(String),
    Failed(String),
}

static NOW: Mutex<Now> = Mutex::new(Now::Idle);
/// a side-by-side install's status, read from disk
static SIDE: Mutex<Option<Value>> = Mutex::new(None);

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Do {
    Check,
    Update,
    Notes,
}

#[derive(Clone, PartialEq, Debug)]
pub enum Line {
    /// nothing to do: a quiet link next to the session count (`None`: just text)
    Quiet(String, Option<Do>),
    /// a row of its own: text, what's wrong with it, the button, whether there are release notes
    Row { text: String, bad: bool, button: Option<&'static str>, notes: bool },
}

pub fn line(u: &Value, now: &Now, at: i64) -> Option<Line> {
    let row = |text: String, button, notes| Line::Row { text, bad: false, button, notes };
    let has_notes = u["notes_url"].is_string();
    match now {
        Now::Updating(s) => return Some(row(s.clone(), None, false)),
        Now::Failed(_) => return Some(Line::Row { text: "The update didn't finish".into(), bad: true, button: Some("Retry"), notes: false }),
        _ => {}
    }
    let latest = || u["latest"].as_str().filter(|v| updater::is_newer(v, u["version"].as_str().unwrap_or("")));
    let pct = u["progress"]["total"].as_u64().filter(|t| *t > 0).map(|t| u["progress"]["done"].as_u64().unwrap_or(0) * 100 / t);
    match (u["mode"].as_str()?, u["phase"].as_str().unwrap_or("")) {
        ("dev", _) => return None,
        (_, "applying") => return Some(row("Updating…".into(), None, false)),
        ("installed", _) if u["staged"].is_string() => return Some(row(format!("{} is ready", u["staged"].as_str().unwrap_or("")), Some("Update"), has_notes)),
        (_, "downloading") => return Some(row(format!("Downloading {}{}", latest().unwrap_or("the update"), pct.map(|p| format!(" — {p}%")).unwrap_or_default()), None, false)),
        ("side", _) => {
            if let Some(v) = latest() {
                return Some(row(format!("{v} is available"), Some("Update"), has_notes));
            }
        }
        _ => {}
    }
    Some(if *now == Now::Checking || u["phase"] == "checking" {
        Line::Quiet("Checking…".into(), None)
    } else if u["error"].is_string() {
        Line::Quiet("Update check failed, retry".into(), Some(Do::Check))
    } else if at - u["last_check"].as_i64().unwrap_or(0) < FRESH_SECS {
        Line::Quiet("Up to date".into(), Some(Do::Check))
    } else {
        Line::Quiet("Check for updates".into(), Some(Do::Check))
    })
}

/// A line `wtd update setup` prints while it works → what to show for it.
fn step(l: &str) -> Option<String> {
    let l = l.trim();
    if let Some(p) = l.strip_prefix("peer ") {
        return Some(format!("Updating {p}…"));
    }
    if l == "installing" {
        return Some("Installing…".into());
    }
    let n = l.strip_suffix('%')?;
    n.parse::<u8>().ok().map(|n| format!("Downloading — {n}%"))
}

/// How it ended → (version it is on now, what went wrong). `None`: it hasn't said.
fn outcome(out: &str) -> Option<(Option<String>, Vec<String>)> {
    let v = out.lines().rev().find_map(|l| serde_json::from_str::<Value>(l.trim()).ok().filter(Value::is_object))?;
    let bad = v["peers"].as_array().into_iter().flatten().filter(|p| p["ok"] != true);
    Some((v["updated"].as_str().map(String::from), bad.map(|p| format!("{}: {}", p["name"].as_str().unwrap_or("?"), p["error"].as_str().unwrap_or("failed"))).collect()))
}

fn log_file() -> Option<PathBuf> {
    crate::paths::dev_root().ok().map(|d| crate::paths::state_dir(&d).join("tray-update.log"))
}

pub fn now() -> Now {
    NOW.lock().unwrap().clone()
}

fn set(n: Now, wake: &dyn Fn()) {
    *NOW.lock().unwrap() = n;
    wake();
}

/// The status to draw: the daemon's, or for a side-by-side install the one on disk.
pub fn status(daemon: Option<Value>) -> Value {
    SIDE.lock().unwrap().clone().or(daemon).unwrap_or(Value::Null)
}

/// The flyout opened: read where things are, and look for a new version if that was a while ago.
pub fn opened(wake: impl Fn() + Send + 'static) {
    std::thread::spawn(move || {
        if updater::side_layout().is_none() {
            return;
        }
        let v = updater::status_json("idle", None);
        let old = crate::daemon::now() - v["last_check"].as_i64().unwrap_or(0) >= FRESH_SECS;
        *SIDE.lock().unwrap() = Some(v);
        wake();
        if old {
            look(&wake);
        }
    });
}

/// "Check for updates". False when the daemon has to do it.
pub fn check(wake: impl Fn() + Send + 'static) -> bool {
    if SIDE.lock().unwrap().is_none() {
        return false;
    }
    std::thread::spawn(move || look(&wake));
    true
}

fn look(wake: &dyn Fn()) {
    let Some(l) = updater::side_layout() else { return };
    {
        let mut n = NOW.lock().unwrap();
        if matches!(*n, Now::Checking | Now::Updating(_)) {
            return;
        }
        *n = Now::Checking;
    }
    wake();
    let _ = updater::check_side(&l, updater::Settings::load().channel); // its error is in the status
    *SIDE.lock().unwrap() = Some(updater::status_json("idle", None));
    let mut n = NOW.lock().unwrap();
    if *n == Now::Checking {
        *n = Now::Idle; // unless an update was started meanwhile
    }
    drop(n);
    wake();
}

pub fn is_side() -> bool {
    SIDE.lock().unwrap().is_some()
}

/// `wtd update setup`, shown as it goes. `tell` (title, text) reports a failure.
pub fn run(wake: impl Fn() + Send + 'static, tell: impl Fn(&str, &str) + Send + 'static) {
    {
        let mut n = NOW.lock().unwrap();
        if matches!(*n, Now::Updating(_)) {
            return;
        }
        *n = Now::Updating("Starting the update…".into());
    }
    wake();
    std::thread::spawn(move || {
        let r = log_file().ok_or_else(|| "no dev root".to_string()).and_then(|log| follow(&crate::paths::wtd_exe(), &log, &|s| set(Now::Updating(s), &wake)));
        if let Some(l) = log_file() {
            let _ = std::fs::remove_file(l);
        }
        if updater::side_layout().is_some() {
            *SIDE.lock().unwrap() = Some(updater::status_json("idle", None));
        }
        match r {
            Ok(bad) if bad.is_empty() => set(Now::Idle, &wake),
            Ok(bad) => {
                set(Now::Failed(bad.join("\n")), &wake);
                tell("An install in WSL wasn't updated", &bad.join("\n"));
            }
            Err(e) => {
                tell("The update didn't finish", &e);
                set(Now::Failed(e), &wake);
            }
        }
    });
}

fn follow(exe: &Path, log: &Path, say: &dyn Fn(String)) -> Result<Vec<String>, String> {
    let e = |e: std::io::Error| e.to_string();
    if let Some(d) = log.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let out = std::fs::File::create(log).map_err(e)?;
    let mut c = Command::new(exe);
    c.args(["update", "setup"]).stdin(Stdio::null()).stdout(out.try_clone().map_err(e)?).stderr(out);
    let mut child = crate::sys::no_window(&mut c).spawn().map_err(e)?;
    let mut shown = String::new();
    let read = || String::from_utf8_lossy(&std::fs::read(log).unwrap_or_default()).into_owned();
    let st = loop {
        if let Some(st) = child.try_wait().map_err(e)? {
            break st;
        }
        if let Some(s) = read().lines().rev().find_map(step).filter(|s| *s != shown) {
            shown = s.clone();
            say(s);
        }
        std::thread::sleep(Duration::from_millis(300));
    };
    let text = read();
    if !st.success() {
        let why = text.lines().map(str::trim).filter(|l| !l.is_empty() && step(l).is_none()).collect::<Vec<_>>().join(" ");
        return Err(if why.is_empty() { format!("wtd update setup ended with {st}") } else { why.chars().take(240).collect() });
    }
    Ok(outcome(&text).map(|(_, bad)| bad).unwrap_or_default())
}

/// A tray started by an update: (title, text) to say it is done. The command writes its last line just after
/// starting us, so this waits for it a little.
pub fn finished() -> Option<(String, String)> {
    let log = log_file()?;
    let age = SystemTime::now().duration_since(std::fs::metadata(&log).ok()?.modified().ok()?).unwrap_or_default();
    let r = (age < Duration::from_secs(120)).then(|| {
        for _ in 0..20 {
            if let Some(o) = std::fs::read_to_string(&log).ok().and_then(|t| outcome(&t)) {
                return Some(o);
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        None
    });
    let _ = std::fs::remove_file(&log);
    let (ver, bad) = r??;
    let text = if bad.is_empty() { "Reload VS Code windows to use the new panel.".to_string() } else { format!("Not updated: {}", bad.join("\n")) };
    Some((format!("WorkTreeDev is now {}", ver?), text.chars().take(250).collect()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn text(l: Option<Line>) -> String {
        match l {
            None => "-".into(),
            Some(Line::Quiet(s, d)) => format!("{s}|{d:?}"),
            Some(Line::Row { text, bad, button, notes }) => format!("{text}|{}|{bad}|{notes}", button.unwrap_or("")),
        }
    }

    #[test]
    fn the_line_says_what_can_be_done() {
        let side = |latest: Value, last: i64, err: Value| json!({ "mode": "side", "version": "0.2.0-beta.25", "phase": "idle", "latest": latest, "last_check": last, "error": err, "notes_url": "https://x/y" });
        let t = |u: &Value, n: &Now| text(line(u, n, 10_000));
        assert_eq!(t(&side(json!("0.2.0-beta.26"), 0, Value::Null), &Now::Idle), "0.2.0-beta.26 is available|Update|false|true");
        assert_eq!(t(&side(json!("0.2.0-beta.26"), 0, Value::Null), &Now::Checking), "0.2.0-beta.26 is available|Update|false|true", "a known update stays while looking again");
        assert_eq!(t(&side(Value::Null, 9_900, Value::Null), &Now::Idle), "Up to date|Some(Check)");
        assert_eq!(t(&side(Value::Null, 1, Value::Null), &Now::Idle), "Check for updates|Some(Check)");
        assert_eq!(t(&side(Value::Null, 1, Value::Null), &Now::Checking), "Checking…|None");
        assert_eq!(t(&side(Value::Null, 9_900, json!("offline")), &Now::Idle), "Update check failed, retry|Some(Check)");
        assert_eq!(t(&side(json!("0.2.0-beta.26"), 0, Value::Null), &Now::Updating("Installing…".into())), "Installing…||false|false");
        assert_eq!(t(&side(json!("0.2.0-beta.26"), 0, Value::Null), &Now::Failed("x".into())), "The update didn't finish|Retry|true|false");

        let inst = |phase: &str, staged: Value| json!({ "mode": "installed", "version": "0.2.0", "phase": phase, "latest": "0.3.0", "staged": staged, "last_check": 9_900, "progress": { "done": 1, "total": 4 } });
        assert_eq!(t(&inst("ready", json!("0.3.0")), &Now::Idle), "0.3.0 is ready|Update|false|false");
        assert_eq!(t(&inst("downloading", Value::Null), &Now::Idle), "Downloading 0.3.0 — 25%||false|false");
        assert_eq!(t(&inst("applying", json!("0.3.0")), &Now::Idle), "Updating…||false|false");
        assert_eq!(t(&json!({ "mode": "dev" }), &Now::Idle), "-");
        assert_eq!(t(&Value::Null, &Now::Idle), "-", "the daemon is off, or hasn't said yet");
    }

    #[test]
    fn follows_what_the_update_prints() {
        assert_eq!(["peer ubuntu-next", "42%", "installing", "{}", "x%", ""].map(step), [Some("Updating ubuntu-next…".into()), Some("Downloading — 42%".into()), Some("Installing…".into()), None, None, None]);
        assert_eq!(outcome("5%\ninstalling\n"), None);
        assert_eq!(outcome("installing\n{\"updated\":\"0.3.0\",\"peers\":[{\"name\":\"u\",\"ok\":true},{\"name\":\"v\",\"ok\":false,\"error\":\"offline\"}]}\n"), Some((Some("0.3.0".into()), vec!["v: offline".into()])));
        assert_eq!(outcome("{\"up_to_date\":\"0.3.0\",\"peers\":[]}"), Some((None, vec![])));
    }

    #[cfg(unix)]
    #[test]
    fn runs_it_and_reports_the_reason_it_failed() {
        use std::os::unix::fs::PermissionsExt;
        let d = updater::tests::temp("tray");
        let go = |body: &str| {
            let exe = d.join("wtd");
            std::fs::write(&exe, format!("#!/bin/sh\n[ \"$*\" = 'update setup' ] || exit 9\n{body}\n")).unwrap();
            std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
            let said = Mutex::new(vec![]);
            let r = follow(&exe, &d.join("s/log"), &|s| said.lock().unwrap().push(s));
            (r, said.into_inner().unwrap())
        };
        assert_eq!(go("echo 'peer u'; sleep 1; echo installing; sleep 1; echo '{\"updated\":\"1.0.0\",\"peers\":[]}'"), (Ok(vec![]), vec!["Updating u…".to_string(), "Installing…".into()]));
        assert_eq!(go("echo '7%'; echo 'wtd: no network' >&2; exit 1").0, Err("wtd: no network".into()));
        let _ = std::fs::remove_dir_all(d);
    }
}
