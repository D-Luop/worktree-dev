//! Peers: other daemons (usually the Windows one seen from WSL, or the other way round) whose worktrees
//! this one shows and drives. A peer is a name and a command that ends in `wtd bridge`; everything goes
//! through that command's stdin and stdout, so nothing listens anywhere. See `docs/design/peers.md`.
//!
//!   config.json → "peers": [{ "name": "windows", "command": ["/mnt/c/…/wtd.exe", "bridge", "--start"] }]
//!
//! - `mod.rs`: the setting, and [`Wire`], a running bridge spoken to in JSON lines
//! - `bridge.rs`: `wtd bridge`, the far end
//! - `both.rs`: installs in WSL that start and stop with this one
//! - `cli.rs`: `wtd peer …`, finding installs
//! - `remote.rs`: commands on a peer's worktree (`wtd agent app@windows feat/x`), attaching

pub mod both;
pub mod bridge;
pub mod cli;
pub mod remote;
pub mod update;

use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use wtd_core::model::Snapshot;
use wtd_core::protocol::{method, PROTOCOL_VERSION};

use crate::{paths, sys};

/// A distro may have to boot, and its daemon start, before the first answer.
pub const HELLO_TIMEOUT: Duration = Duration::from_secs(30);
/// The first line is the answer to `hello`; anything longer isn't us.
const MAX_FIRST_LINE: usize = 64 * 1024;
const MAX_LINE: usize = 64 * 1024 * 1024;
const STDERR_KEPT: usize = 8 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub struct Peer {
    pub name: String,
    pub command: Vec<String>,
}

/// Names end up in worktree ids and file names.
pub fn valid_name(s: &str) -> bool {
    !s.is_empty() && s.len() <= 32 && !s.starts_with('-') && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// The configured peers; `WTD_PEERS` (the same JSON list) replaces the setting. An error means the file
/// couldn't be read as JSON (someone is editing it), which isn't the same as having no peers.
pub fn load(dev: &Path) -> Result<Vec<Peer>> {
    if let Some(v) = std::env::var("WTD_PEERS").ok().filter(|v| !v.is_empty()) {
        return Ok(parse(&serde_json::from_str(&v).context("WTD_PEERS isn't JSON")?));
    }
    let file = dev.join(".wtd").join("config.json");
    match std::fs::read_to_string(&file) {
        Ok(t) => {
            let cfg: Value = serde_json::from_str(&t).with_context(|| format!("{} isn't valid JSON", file.display()))?;
            Ok(parse(&cfg["peers"]))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(vec![]),
        Err(e) => Err(e).with_context(|| format!("reading {}", file.display())),
    }
}

/// Entries that make no sense are left out; the first of two with one name wins.
fn parse(v: &Value) -> Vec<Peer> {
    let mut out: Vec<Peer> = vec![];
    for e in v.as_array().into_iter().flatten() {
        let name = e["name"].as_str().unwrap_or("").to_string();
        let command: Option<Vec<String>> = e["command"].as_array().and_then(|a| a.iter().map(|s| s.as_str().map(String::from)).collect());
        if let Some(command) = command.filter(|c| valid_name(&name) && c.first().is_some_and(|p| !p.is_empty())) {
            if !out.iter().any(|p| p.name == name) {
                out.push(Peer { name, command });
            }
        }
    }
    out
}

pub fn find(dev: &Path, name: &str) -> Result<Peer> {
    load(dev)?.into_iter().find(|p| p.name == name).with_context(|| format!("no peer '{name}' (see `wtd peer ls`)"))
}

/// Who this install is, for the other side's `hello`.
pub fn identity(dev: &Path) -> Value {
    json!({
        "platform": wtd_core::model::Platform::host().to_string(),
        "distro": std::env::var("WSL_DISTRO_NAME").ok(),
        "machine": std::fs::read_to_string("/etc/machine-id").ok().map(|s| s.trim().to_string()),
        "instance": instance(dev),
    })
}

/// A random id made on first use. It tells a peer that is really this same install, or one listed twice.
pub fn instance(dev: &Path) -> String {
    let p = paths::state_dir(dev).join("instance-id");
    if let Some(id) = std::fs::read_to_string(&p).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
        return id;
    }
    let id = crate::agent::uuid4();
    let _ = std::fs::create_dir_all(paths::state_dir(dev));
    let _ = std::fs::write(&p, &id);
    id
}

/// WSL runs a Windows program through the socket in `WSL_INTEROP`, which goes away with the terminal it
/// came from. A daemon outlives that terminal, so take whichever socket still answers.
#[cfg(unix)]
fn interop_socket() -> Option<String> {
    use std::os::unix::net::UnixStream;
    let own = std::env::var("WSL_INTEROP").ok();
    let mut all: Vec<_> = std::fs::read_dir("/run/WSL").ok()?.flatten().map(|e| e.path()).filter(|p| p.to_string_lossy().ends_with("_interop")).collect();
    all.sort_by_key(|p| std::cmp::Reverse(std::fs::metadata(p).and_then(|m| m.modified()).ok()));
    own.into_iter().chain(all.into_iter().map(|p| p.to_string_lossy().into_owned())).find(|p| UnixStream::connect(p).is_ok())
}

/// Starting a daemon there was asked for by itself, even if ours is stopped.
static MAY_START: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn may_start() {
    MAY_START.store(true, std::sync::atomic::Ordering::Relaxed);
}

impl Peer {
    /// The distro its command goes into, when that is `wsl.exe -d <distro> …`.
    pub fn wsl_distro(&self) -> Option<&str> {
        let exe = self.command.first()?.rsplit(['/', '\\']).next()?.to_ascii_lowercase();
        if exe != "wsl.exe" && exe != "wsl" {
            return None;
        }
        self.command.windows(2).find(|w| w[0] == "-d" || w[0] == "--distribution").map(|w| w[1].as_str())
    }

    /// Its command starts the daemon there when it isn't running.
    pub fn starts(&self) -> bool {
        self.command.last().is_some_and(|a| a == "--start")
    }

    /// `wsl.exe -d <distro>` boots a distro that is shut down. Retrying in the background mustn't, or
    /// `wsl --shutdown` would never last; connecting because the user asked may.
    pub fn asleep(&self) -> Option<String> {
        if !cfg!(windows) {
            return None;
        }
        let distro = self.wsl_distro()?;
        let up = crate::wsl_backend::running_distros().iter().any(|r| r.eq_ignore_ascii_case(distro));
        (!up).then(|| format!("{distro} isn't running; Connect starts it"))
    }

    /// The configured command, exactly as written (a leading `~/` is the home folder).
    fn command(&self) -> Command {
        let exe = match (self.command[0].strip_prefix("~/"), paths::home_dir()) {
            (Some(rest), Ok(h)) => h.join(rest),
            _ => self.command[0].clone().into(),
        };
        let mut c = Command::new(exe);
        // it follows ours: stopped here means stopped there
        let held = self.starts() && self.wsl_distro().is_some() && !MAY_START.load(std::sync::atomic::Ordering::Relaxed) && paths::dev_root().is_ok_and(|d| crate::daemon::stopped_by_user(&d));
        c.args(&self.command[1..self.command.len() - usize::from(held)]);
        // these point at this install; the peer has its own
        for v in ["WTD_DEV", "WTD_PIPE", "WTD_PROGRAM_DIR", "WTD_DEV_SOURCE", "WTD_PEERS", "WTD_WORKTREE", "WTD_SESSION", "WTD_DETACH"] {
            c.env_remove(v);
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            c.process_group(0); // so a wrapper's children can be ended with it
            if self.command[0].to_ascii_lowercase().ends_with(".exe") {
                if let Some(s) = interop_socket() {
                    c.env("WSL_INTEROP", s);
                }
            }
        }
        sys::no_window(&mut c);
        c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        c
    }

    fn spawn(&self) -> Result<Running> {
        let mut child = self.command().spawn().with_context(|| format!("can't run {}", self.command[0]))?;
        RUNNING.lock().unwrap_or_else(|p| p.into_inner()).insert(child.id());
        let err = Arc::new(Mutex::new(vec![]));
        let (mut from, to) = (child.stderr.take().unwrap(), err.clone());
        std::thread::spawn(move || {
            let mut b = [0u8; 1024];
            while let Ok(n @ 1..) = from.read(&mut b) {
                let mut t = to.lock().unwrap_or_else(|p| p.into_inner());
                t.extend_from_slice(&b[..n]);
                let extra = t.len().saturating_sub(STDERR_KEPT);
                t.drain(..extra);
            }
        });
        Ok(Running { child, err })
    }
}

/// Bridges running now, for [`end_all`].
static RUNNING: Mutex<std::collections::BTreeSet<u32>> = Mutex::new(std::collections::BTreeSet::new());

/// This process is about to exit. A bridge ends by itself when its stdin closes; a command that hangs
/// wouldn't, so end those that can be.
pub fn end_all() {
    #[cfg(unix)]
    for pid in RUNNING.lock().unwrap_or_else(|p| p.into_inner()).iter() {
        unsafe { libc::kill(-(*pid as i32), libc::SIGKILL) };
    }
}

/// A started bridge command. Dropping it ends and reaps the process.
struct Running {
    child: std::process::Child,
    err: Arc<Mutex<Vec<u8>>>,
}

impl Running {
    fn exited_within(&mut self, t: Duration) -> Option<std::process::ExitStatus> {
        let end = Instant::now() + t;
        loop {
            match self.child.try_wait() {
                Ok(Some(s)) => return Some(s),
                Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(20)),
                _ => return None,
            }
        }
    }

    /// What it said when it went away, for the user.
    fn why(&mut self) -> String {
        let status = self.exited_within(Duration::from_secs(1));
        std::thread::sleep(Duration::from_millis(30)); // its last words
        let text = crate::platforms::decode_wsl_output(&self.err.lock().unwrap_or_else(|p| p.into_inner()));
        if text.contains("WorkTreeDev fleet tool") {
            return "the WorkTreeDev there is too old for this: update it".into();
        }
        match (text.lines().map(str::trim).rfind(|l| !l.is_empty()), status) {
            (Some(l), _) => clip(l.strip_prefix("wtd bridge: ").unwrap_or(l)),
            (None, Some(s)) if !s.success() => format!("its command ended ({s})"),
            _ => "it closed the connection".into(),
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        // stdin is closed by now, which is how a bridge is told to finish
        if self.exited_within(Duration::from_millis(500)).is_none() {
            #[cfg(unix)]
            unsafe {
                libc::kill(-(self.child.id() as i32), libc::SIGKILL);
            }
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
        RUNNING.lock().unwrap_or_else(|p| p.into_inner()).remove(&self.child.id());
    }
}

fn clip(s: &str) -> String {
    let s: String = s.chars().filter(|c| !c.is_control()).collect();
    if s.chars().count() > 160 { s.chars().take(160).chain(['…']).collect() } else { s }
}

pub enum Line {
    Json(Value),
    /// Not our protocol.
    Bad(String),
    End,
}

/// A bridge spoken to in JSON lines. Reading and writing have their own threads, so a peer that hangs
/// never holds the caller past its timeout.
pub struct Wire {
    pub lines: Receiver<Line>,
    tx: Sender<Vec<u8>>,
    next: u64,
    run: Running,
}

/// What we say when connecting. From Windows, that includes where our presets are, for a peer in WSL.
pub fn introduction(client: &str, dev: &Path) -> Value {
    json!({ "client": client, "protocol": PROTOCOL_VERSION, "instance": instance(dev), "custom": crate::wsl_backend::path::to_mnt(&crate::custom::root(dev)) })
}

/// Connect and introduce ourselves. WSL now and then stalls or refuses a connection, and is fine the
/// next time; nothing has been asked of the peer yet, so trying again is safe.
pub fn reach(peer: &Peer, client: &str, dev: &Path) -> Result<Wire> {
    let ask = || {
        let mut w = Wire::open(peer)?;
        w.hello(client, dev)?;
        Ok(w)
    };
    match ask() {
        Err(e) if stalled(&format!("{e:#}")) => ask(),
        r => r,
    }
}

pub fn stalled(why: &str) -> bool {
    why.contains("no answer within") || why.contains("doesn't answer") || why.contains("Wsl/Service/")
}

impl Wire {
    pub fn open(peer: &Peer) -> Result<Wire> {
        let mut run = peer.spawn()?;
        let (mut stdin, stdout) = (run.child.stdin.take().unwrap(), run.child.stdout.take().unwrap());
        let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
        std::thread::spawn(move || {
            // an empty message closes the peer's stdin
            while let Some(l) = rx.recv().ok().filter(|l| !l.is_empty()) {
                if stdin.write_all(&l).and_then(|_| stdin.flush()).is_err() {
                    break;
                }
            }
        });
        let (out, lines) = std::sync::mpsc::sync_channel(256);
        std::thread::spawn(move || {
            let (mut r, mut cap) = (BufReader::with_capacity(64 * 1024, stdout), MAX_FIRST_LINE);
            loop {
                let l = read_line(&mut r, cap);
                let last = !matches!(l, Line::Json(_));
                if out.send(l).is_err() || last {
                    return;
                }
                cap = MAX_LINE;
            }
        });
        Ok(Wire { lines, tx, next: 1, run })
    }

    pub fn sender(&self) -> Sender<Vec<u8>> {
        self.tx.clone()
    }

    pub fn send(&self, id: u64, method: &str, params: &Value) {
        let _ = self.tx.send(request_line(id, method, params));
    }

    /// One request and its answer (pushes in between are dropped).
    pub fn request(&mut self, method: &str, params: Value, timeout: Duration) -> Result<Value> {
        self.request_unless(method, params, timeout, || false)
    }

    /// The same, given up as soon as `cancelled` says so.
    pub fn request_unless(&mut self, method: &str, params: Value, timeout: Duration, cancelled: impl Fn() -> bool) -> Result<Value> {
        let id = self.next;
        self.next += 1;
        self.send(id, method, &params);
        let end = Instant::now() + timeout;
        loop {
            if cancelled() {
                bail!("cancelled");
            }
            let left = end.saturating_duration_since(Instant::now());
            match self.lines.recv_timeout(left.min(Duration::from_millis(500))) {
                Err(RecvTimeoutError::Timeout) if !left.is_zero() => {}
                Ok(Line::Json(v)) if v["id"].as_u64() == Some(id) => {
                    return match v["error"].as_str() {
                        Some(e) => bail!("{e}"),
                        None => Ok(v["result"].clone()),
                    }
                }
                Ok(Line::Json(_)) => {}
                Ok(Line::Bad(t)) => bail!("that isn't WorkTreeDev answering: {t}"),
                Ok(Line::End) | Err(RecvTimeoutError::Disconnected) => bail!("{}", self.why()),
                Err(RecvTimeoutError::Timeout) => bail!("no answer within {}s", timeout.as_secs()),
            }
        }
    }

    /// Its state as it stands: the first thing a new subscriber is sent.
    pub fn snapshot(&mut self, timeout: Duration) -> Result<Snapshot> {
        self.request(method::SUBSCRIBE, json!({}), timeout)?;
        let end = Instant::now() + timeout;
        loop {
            match self.lines.recv_timeout(end.saturating_duration_since(Instant::now())) {
                Ok(Line::Json(v)) if v["event"] == "snapshot" => return Ok(serde_json::from_value(v["snapshot"].clone())?),
                Ok(Line::Json(_)) => {}
                Err(RecvTimeoutError::Timeout) => bail!("no answer within {}s", timeout.as_secs()),
                _ => bail!("{}", self.why()),
            }
        }
    }

    /// Introduce ourselves; checks that both sides speak the same protocol.
    pub fn hello(&mut self, client: &str, dev: &Path) -> Result<Value> {
        let h = self.request(method::HELLO, introduction(client, dev), HELLO_TIMEOUT)?;
        check_protocol(&h)?;
        Ok(h)
    }

    pub fn why(&mut self) -> String {
        self.run.why()
    }
}

impl Drop for Wire {
    fn drop(&mut self) {
        let _ = self.tx.send(vec![]);
    }
}

pub fn request_line(id: u64, method: &str, params: &Value) -> Vec<u8> {
    let mut l = json!({ "id": id, "method": method, "params": params }).to_string().into_bytes();
    l.push(b'\n');
    l
}

pub fn check_protocol(hello: &Value) -> Result<()> {
    match hello["protocol"].as_u64() {
        Some(p) if p == PROTOCOL_VERSION as u64 => Ok(()),
        Some(p) => bail!("it speaks protocol {p} and this side {PROTOCOL_VERSION}: update the older of the two (it is version {})", hello["version"].as_str().unwrap_or("?")),
        None => bail!("that isn't WorkTreeDev answering"),
    }
}

/// The next JSON line, never holding more than `cap` bytes of it.
fn read_line(r: &mut impl BufRead, cap: usize) -> Line {
    let mut buf = vec![];
    loop {
        buf.clear();
        match r.by_ref().take(cap as u64).read_until(b'\n', &mut buf) {
            Ok(0) | Err(_) => return Line::End,
            Ok(_) if buf.last() != Some(&b'\n') && buf.len() < cap => return Line::End, // cut off mid-line
            Ok(_) if buf.iter().all(u8::is_ascii_whitespace) => continue,
            Ok(_) => {}
        }
        return match serde_json::from_slice::<Value>(&buf) {
            Ok(v) if v.is_object() => Line::Json(v),
            _ => Line::Bad(clip(&String::from_utf8_lossy(&buf[..buf.len().min(400)]))),
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_only_sensible_entries() {
        let p = parse(&json!([
            { "name": "windows", "command": ["/x/wtd.exe", "bridge"] },
            { "name": "windows", "command": ["/other"] },
            { "name": "Bad Name", "command": ["/x"] },
            { "name": "a/b", "command": ["/x"] },
            { "name": "none", "command": [] },
            { "name": "text", "command": "/x bridge" },
            { "name": "mixed", "command": ["/x", 1] },
            "junk"
        ]));
        assert_eq!(p, [Peer { name: "windows".into(), command: vec!["/x/wtd.exe".into(), "bridge".into()] }]);
        assert!(parse(&Value::Null).is_empty());
        for bad in ["", "a@b", "A", "-x", "a b", "ünï"] {
            assert!(!valid_name(bad), "{bad}");
        }
    }

    #[test]
    fn a_broken_config_is_not_the_same_as_no_peers() {
        let t = std::env::temp_dir().join(format!("wtd-peercfg-{}", std::process::id()));
        std::fs::create_dir_all(t.join(".wtd")).unwrap();
        assert!(load(&t).unwrap().is_empty());
        std::fs::write(t.join(".wtd/config.json"), "{ \"peers\": [").unwrap();
        assert!(load(&t).is_err());
        std::fs::remove_dir_all(&t).ok();
    }

    #[test]
    fn lines_are_bounded_and_must_be_json_objects() {
        let next = |s: &str, cap| read_line(&mut std::io::Cursor::new(s.as_bytes().to_vec()), cap);
        assert!(matches!(next("\n\n{\"id\":1}\n", 100), Line::Json(v) if v["id"] == 1));
        assert!(matches!(next("Welcome to the shell\n{}", 100), Line::Bad(t) if t == "Welcome to the shell"));
        assert!(matches!(next(&"x".repeat(1000), 100), Line::Bad(_)));
        assert!(matches!(next("{\"id\":1", 100), Line::End));
        assert!(matches!(next("", 100), Line::End));
    }

    #[test]
    fn protocol_mismatch_says_what_to_do() {
        assert!(check_protocol(&json!({ "protocol": PROTOCOL_VERSION })).is_ok());
        let e = check_protocol(&json!({ "protocol": 99, "version": "9.0" })).unwrap_err().to_string();
        assert!(e.contains("99") && e.contains("9.0") && e.contains("update"), "{e}");
    }

    #[cfg(unix)]
    #[test]
    fn a_hung_or_noisy_command_is_reported_and_reaped() {
        let sh = |s: &str| Peer { name: "t".into(), command: vec!["/bin/sh".into(), "-c".into(), s.into()] };
        let ask = |s: &str, t| {
            let mut w = Wire::open(&sh(s)).unwrap();
            let pid = w.run.child.id();
            let e = w.request("hello", json!({}), Duration::from_millis(t)).unwrap_err().to_string();
            drop(w);
            assert!(!Path::new(&format!("/proc/{pid}")).exists(), "left {s} behind");
            e
        };
        assert!(ask("sleep 60 & sleep 60", 200).contains("no answer"));
        assert!(ask("echo hi there; sleep 60", 5000).contains("hi there"));
        assert!(ask("echo broken pipes >&2; exit 4", 5000).contains("broken pipes"));
        assert!(ask("exit 4", 5000).contains("4"));
        assert!(Wire::open(&Peer { name: "t".into(), command: vec!["/no/such/wtd".into()] }).is_err());
    }
}
