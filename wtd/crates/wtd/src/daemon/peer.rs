//! The daemon's side of peers: one supervised bridge per configured peer. What the peer pushes becomes
//! rows here, requests about those rows go back to it. Everything that can block (starting the command,
//! reading, waiting) is on the link's own threads, so a peer that is slow, gone or broken never holds
//! up local work. With no peers configured nothing here runs but a glance at the config file.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};
use tokio::sync::Notify;
use wtd_core::model::{peer_id, split_peer, MessageState, Metrics, PeerInfo, PeerState, PeerUsage, Platform, SessionUsage, Snapshot, Worktree, DEV_ID};
use wtd_core::protocol::{method, Push, Request};

use super::{now, Daemon, Inner};
use crate::peer::{self, request_line, Line, Peer, Wire};
use crate::wsl_backend;

const TICK: Duration = Duration::from_secs(2);
/// A peer that restarts (an update, a reboot of its distro) is back within this; don't flicker.
const GRACE: Duration = Duration::from_secs(5);
/// Ask a silent peer whether it's still there after this long…
const PING_AFTER: Duration = Duration::from_secs(15);
/// …and give up on it after this long.
const SILENT_MAX: Duration = Duration::from_secs(35);
/// Measured every two seconds, less often under load.
const USAGE_FRESH: Duration = Duration::from_secs(20);
const BACKOFF_MIN: Duration = Duration::from_secs(1);
const BACKOFF_MAX: Duration = Duration::from_secs(60);
const CALL_TIMEOUT: Duration = Duration::from_secs(20);
/// Removing a worktree with a lot in it takes a while.
const SLOW_TIMEOUT: Duration = Duration::from_secs(180);

type Answer = std::result::Result<Value, String>;

#[derive(Default)]
pub(super) struct Peers {
    links: Mutex<BTreeMap<String, Link>>,
    next_link: AtomicU64,
    /// Look at the config again now.
    wake: Notify,
}

struct Link {
    /// Tells a replaced link's thread that it is no longer the one.
    no: u64,
    peer: Peer,
    info: PeerInfo,
    conn: Option<Arc<Conn>>,
    /// Its rows match what it last sent, and it's connected.
    current: bool,
    down_since: Option<Instant>,
    marked: bool,
    usage: Option<(Instant, PeerUsage)>,
    /// A message: try again now. Dropped: finish.
    ctl: Sender<()>,
}

/// The requests in flight on a connected peer.
struct Conn {
    tx: Sender<Vec<u8>>,
    next: AtomicU64,
    waiting: Mutex<HashMap<u64, Sender<Answer>>>,
}

impl Conn {
    fn call(&self, method: &str, params: &Value, timeout: Duration) -> Result<Value> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = std::sync::mpsc::channel();
        lock(&self.waiting).insert(id, tx);
        let _ = self.tx.send(request_line(id, method, params));
        let r = rx.recv_timeout(timeout);
        lock(&self.waiting).remove(&id);
        match r {
            Ok(r) => r.map_err(|e| anyhow!(e)),
            Err(RecvTimeoutError::Timeout) => bail!("no answer within {}s", timeout.as_secs()),
            Err(RecvTimeoutError::Disconnected) => bail!("the connection was lost"),
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

// Lock order: `Daemon::inner` before `Peers::links`. Never take `inner` while holding `links`.
impl Peers {
    pub fn infos(&self) -> Vec<PeerInfo> {
        lock(&self.links).values().map(|l| l.info.clone()).collect()
    }

    /// What the sessions of linked WSL installs use, as last heard.
    pub fn usage(&self) -> Vec<PeerUsage> {
        lock(&self.links).values().filter_map(|l| l.usage.as_ref()).filter(|(t, _)| t.elapsed() < USAGE_FRESH).map(|(_, u)| u.clone()).collect()
    }

    /// What this side calls the install `instance`; `remote` when it isn't one of our peers.
    pub fn name_of(&self, instance: &str) -> String {
        lock(&self.links).values().find(|l| !instance.is_empty() && l.info.instance == instance).map(|l| l.peer.name.clone()).unwrap_or_else(|| "remote".into())
    }

    /// Whether the rows we have for `name` are all there is.
    pub fn is_current(&self, name: &str) -> bool {
        lock(&self.links).get(name).is_some_and(|l| l.current)
    }

    pub fn retry(&self, name: Option<&str>) {
        for l in lock(&self.links).values().filter(|l| name.is_none_or(|n| n == l.peer.name)) {
            let _ = l.ctl.send(());
        }
        self.wake.notify_one();
    }

    fn conn(&self, name: &str) -> Result<(Peer, Arc<Conn>)> {
        let links = lock(&self.links);
        let l = links.get(name).with_context(|| format!("no peer '{name}'"))?;
        match &l.conn {
            Some(c) => Ok((l.peer.clone(), c.clone())),
            None => bail!("{name} isn't connected{}", if l.info.detail.is_empty() { String::new() } else { format!(": {}", l.info.detail) }),
        }
    }

    /// `platforms.list` with the peers a new worktree can go to.
    pub fn with_platforms(&self, mut v: Value) -> Value {
        if let Some(list) = v.as_array_mut() {
            for i in self.infos() {
                let ok = i.state == PeerState::Connected;
                list.push(json!({
                    "id": format!("{}{}", peer::remote::PLATFORM, i.name), "kind": "peer", "peer": i.name, "platform": i.platform,
                    "tools": { "git": ok, "claude": ok, "codex": ok }, "ok": ok,
                    "hints": if ok { vec![] } else { vec![format!("not connected{}", if i.detail.is_empty() { String::new() } else { format!(": {}", i.detail) })] },
                }));
            }
        }
        v
    }
}

/// What a peer is sent: this daemon's own worktrees and nothing it got from its own peers, so two
/// daemons that list each other don't mirror each other's mirrors.
pub(super) fn for_peer(p: Push) -> Option<Push> {
    let own = |w: &Worktree| w.peer.is_none() && w.id != DEV_ID;
    match p {
        Push::Snapshot { rev, snapshot } => Some(Push::Snapshot {
            rev,
            snapshot: Snapshot { rev, dev_root: snapshot.dev_root, worktrees: snapshot.worktrees.into_iter().filter(own).collect(), accounts: snapshot.accounts, ..Default::default() },
        }),
        Push::Accounts { .. } => Some(p),
        Push::Metrics { rev, metrics } => Some(Push::Metrics { rev, metrics: Metrics { disk: None, others: vec![], peers: vec![], ..metrics } }),
        Push::Upsert { rev, worktree } => own(&worktree).then_some(Push::Upsert { rev, worktree }),
        Push::Remove { rev, id } => split_peer(&id).is_none().then_some(Push::Remove { rev, id }),
        Push::Release { id } => split_peer(&id).is_none().then_some(Push::Release { id }),
        Push::Started { id, by } => (split_peer(&id).is_none() && split_peer(&by).is_none()).then_some(Push::Started { id, by }),
        Push::Shutdown => Some(Push::Shutdown),
        _ => None,
    }
}

// --- supervision --------------------------------------------------------------------------------------

pub(super) async fn peers_loop(d: Arc<Daemon>) {
    let mut bad_config = false;
    loop {
        let dev = d.dev.clone();
        match tokio::task::spawn_blocking(move || peer::load(&dev)).await {
            Ok(Ok(want)) => {
                bad_config = false;
                apply_config(&d, want);
            }
            Ok(Err(e)) if !bad_config => {
                bad_config = true;
                eprintln!("[{}] peers unchanged: {e:#}", now());
            }
            _ => {}
        }
        mark_lost(&d);
        tokio::select! {
            _ = tokio::time::sleep(TICK) => {}
            _ = d.peers.wake.notified() => {}
        }
    }
}

/// Start links for new peers and end those of removed or changed ones, with their rows.
fn apply_config(d: &Arc<Daemon>, want: Vec<Peer>) {
    let mut started = vec![];
    let gone: Vec<String> = {
        let mut links = lock(&d.peers.links);
        let gone: Vec<String> = links.values().filter(|l| !want.contains(&l.peer)).map(|l| l.peer.name.clone()).collect();
        for g in &gone {
            links.remove(g);
        }
        for p in want {
            if links.contains_key(&p.name) {
                continue;
            }
            let (ctl, rx) = std::sync::mpsc::channel();
            let no = d.peers.next_link.fetch_add(1, Ordering::Relaxed);
            let info = PeerInfo { name: p.name.clone(), command: p.command.clone(), ..Default::default() };
            links.insert(p.name.clone(), Link { no, peer: p.clone(), info, conn: None, current: false, down_since: Some(Instant::now()), marked: false, usage: None, ctl });
            started.push((p, no, rx));
        }
        gone
    };
    if gone.is_empty() && started.is_empty() {
        return;
    }
    {
        let mut inner = d.lock();
        for g in &gone {
            drop_rows(d, &mut inner, g, &HashSet::new());
        }
        push_peers(d, &mut inner);
    }
    for (p, no, rx) in started {
        let d = d.clone();
        std::thread::spawn(move || run_link(&d, &p, no, &rx));
    }
}

fn push_peers(d: &Daemon, inner: &mut Inner) {
    inner.rev += 1;
    let _ = d.tx.send(Push::Peers { rev: inner.rev, peers: d.peers.infos() });
}

fn drop_rows(d: &Daemon, inner: &mut Inner, name: &str, keep: &HashSet<String>) {
    let ids: Vec<String> = inner.worktrees.values().filter(|w| w.peer.as_deref() == Some(name) && !keep.contains(&w.id)).map(|w| w.id.clone()).collect();
    for id in ids {
        d.remove(inner, &id);
    }
}

/// Peers that have been away for a moment: their rows stay, as last seen, but marked and not live.
fn mark_lost(d: &Daemon) {
    let lost: Vec<String> = lock(&d.peers.links)
        .values_mut()
        .filter(|l| !l.marked && l.down_since.is_some_and(|t| t.elapsed() >= GRACE))
        .map(|l| {
            l.marked = true;
            l.peer.name.clone()
        })
        .collect();
    if lost.is_empty() {
        return;
    }
    let mut inner = d.lock();
    let rows: Vec<Worktree> = inner.worktrees.values().filter(|w| w.peer.as_ref().is_some_and(|p| lost.contains(p))).cloned().collect();
    for mut w in rows {
        w.unreachable = true;
        w.live = false;
        w.hosted = false;
        d.upsert(&mut inner, w);
    }
}

/// Change a link's state (if it is still the current one) and tell the clients. False: it was replaced.
fn update(d: &Daemon, name: &str, no: u64, f: impl FnOnce(&mut Link)) -> bool {
    let mut inner = d.lock();
    let changed = {
        let mut links = lock(&d.peers.links);
        let Some(l) = links.get_mut(name).filter(|l| l.no == no) else { return false };
        let before = l.info.clone();
        f(l);
        l.info != before
    };
    if changed {
        push_peers(d, &mut inner);
    }
    true
}

enum End {
    /// The peer was removed from the settings, or the link replaced.
    Removed,
    Lost(String),
    /// Trying again soon won't help.
    Unusable(String),
}

fn run_link(d: &Arc<Daemon>, p: &Peer, no: u64, ctl: &Receiver<()>) {
    let mut backoff = BACKOFF_MIN;
    let mut said = String::new();
    let mut asked = true; // the daemon was just started, or the peer added: its distro may boot
    loop {
        let started = Instant::now();
        let end = match p.asleep() {
            Some(why) if !asked => End::Lost(why),
            _ => connect_and_follow(d, p, no, ctl).unwrap_or_else(|e| End::Lost(format!("{e:#}"))),
        };
        let (state, why) = match end {
            End::Removed => return,
            End::Lost(w) => (PeerState::Offline, w),
            End::Unusable(w) => (PeerState::Unusable, w),
        };
        if said != why {
            eprintln!("[{}] peer {}: {why}", now(), p.name);
            said = why.clone();
        }
        let current = update(d, &p.name, no, |l| {
            l.info.state = state;
            l.info.detail = why;
            l.info.worktrees = 0;
            l.conn = None;
            l.current = false;
            l.down_since.get_or_insert_with(Instant::now);
        });
        if !current {
            return;
        }
        backoff = match state {
            PeerState::Unusable => BACKOFF_MAX,
            _ if started.elapsed() > BACKOFF_MAX => BACKOFF_MIN, // it had worked for a while
            _ => backoff,
        };
        asked = match ctl.recv_timeout(backoff) {
            Ok(()) => true,
            Err(RecvTimeoutError::Timeout) => false,
            Err(RecvTimeoutError::Disconnected) => return,
        };
        while ctl.try_recv().is_ok() {}
        backoff = if asked { BACKOFF_MIN } else { (backoff * 2).min(BACKOFF_MAX) };
        if asked {
            said.clear();
            update(d, &p.name, no, |l| l.info.state = PeerState::Connecting);
        }
    }
}

fn connect_and_follow(d: &Arc<Daemon>, p: &Peer, no: u64, ctl: &Receiver<()>) -> Result<End> {
    let mut wire = Wire::open(p)?;
    let me = peer::introduction("peer", &d.dev);
    let removed = || matches!(ctl.try_recv(), Err(TryRecvError::Disconnected));
    let hello = match wire.request_unless(method::HELLO, me, peer::HELLO_TIMEOUT, removed) {
        Ok(h) => h,
        Err(e) if e.to_string().contains("isn't WorkTreeDev") || e.to_string().contains("too old") => return Ok(End::Unusable(e.to_string())),
        Err(e) => return Err(e),
    };
    if let Err(e) = peer::check_protocol(&hello) {
        return Ok(End::Unusable(e.to_string()));
    }
    let instance = hello["instance"].as_str().unwrap_or("").to_string();
    if instance == peer::instance(&d.dev) {
        return Ok(End::Unusable("its command reaches this same install, not another one".into()));
    }
    let twin = lock(&d.peers.links).values().find(|l| l.no != no && l.conn.is_some() && !instance.is_empty() && l.info.instance == instance).map(|l| l.peer.name.clone());
    if let Some(t) = twin {
        return Ok(End::Unusable(format!("it is the same install as '{t}'")));
    }
    let view = View::new(p, &hello);
    let conn = Arc::new(Conn { tx: wire.sender(), next: AtomicU64::new(1_000), waiting: Default::default() });
    conn.tx.send(request_line(1, method::SUBSCRIBE, &json!({}))).ok();
    let (platform, version, root) = (view.platform.to_string(), hello["version"].as_str().unwrap_or("").to_string(), hello["dev_root"].as_str().unwrap_or("").to_string());
    // not "connected" until its worktrees are here
    let mut synced = false;
    let mut heard = Instant::now();
    let mut pinged = false;
    // its sessions use this computer too: have it measure them while someone here is looking
    let (counts, mut watching) = (view.host == Platform::Windows && view.platform.is_wsl(), false);
    loop {
        // ("try again" while connected: nothing to do)
        if removed() {
            return Ok(End::Removed);
        }
        if counts && synced && watching != (d.lock().metrics_subs > 0) {
            watching = !watching;
            let _ = conn.tx.send(request_line(3, method::METRICS_WATCH, &json!({ "on": watching })));
        }
        let v = match wire.lines.recv_timeout(Duration::from_millis(500)) {
            Ok(Line::Json(v)) => v,
            Ok(Line::Bad(t)) => return Ok(End::Unusable(format!("it sent something that isn't ours: {t}"))),
            Ok(Line::End) | Err(RecvTimeoutError::Disconnected) => return Ok(End::Lost(wire.why())),
            Err(RecvTimeoutError::Timeout) => {
                if heard.elapsed() > SILENT_MAX {
                    return Ok(End::Lost("it stopped answering".into()));
                }
                if heard.elapsed() > PING_AFTER && !pinged {
                    pinged = true;
                    let _ = conn.tx.send(request_line(2, method::PEER_LIST, &json!({})));
                }
                continue;
            }
        };
        heard = Instant::now();
        pinged = false;
        if v["event"].is_null() {
            if let Some(tx) = v["id"].as_u64().and_then(|id| lock(&conn.waiting).remove(&id)) {
                let _ = tx.send(match v["error"].as_str() {
                    Some(e) => Err(e.to_string()),
                    None => Ok(v["result"].clone()),
                });
            }
            continue;
        }
        let snapshot = v["event"] == "snapshot";
        let push: Push = match serde_json::from_value(v) {
            Ok(p) => p,
            Err(e) if snapshot => return Ok(End::Unusable(format!("its version ({version}) says things this one can't read ({e}): update both"))),
            Err(_) => continue, // an event this version doesn't know
        };
        if matches!(push, Push::Shutdown) {
            return Ok(End::Lost("its daemon was stopped".into()));
        }
        let Some(n) = apply(d, &view, no, push) else { return Ok(End::Removed) };
        let first = !synced && snapshot;
        synced |= snapshot;
        if synced {
            update(d, &p.name, no, |l| {
                l.info = PeerInfo { state: PeerState::Connected, detail: String::new(), version: version.clone(), platform: platform.clone(), dev_root: root.clone(), instance: instance.clone(), worktrees: n, ..std::mem::take(&mut l.info) };
                l.conn = Some(conn.clone());
                l.current = true;
                l.down_since = None;
                l.marked = false;
            });
        }
        if first {
            eprintln!("[{}] peer {}: connected, {n} worktree(s)", now(), p.name);
            relay_messages(d, &p.name);
        }
    }
}

// --- its rows here ------------------------------------------------------------------------------------

/// How a peer's rows look from this side.
struct View {
    name: String,
    platform: Platform,
    /// Both sides are the same Linux system: paths are the same ones.
    same_system: bool,
    host: Platform,
    own_distro: Option<String>,
}

impl View {
    fn new(p: &Peer, hello: &Value) -> View {
        let host = Platform::host();
        let own_distro = std::env::var("WSL_DISTRO_NAME").ok();
        let distro = hello["distro"].as_str().or_else(|| p.wsl_distro());
        let theirs: Platform = hello["platform"].as_str().and_then(|s| s.parse().ok()).unwrap_or_default();
        let machine = hello["machine"].as_str().filter(|m| !m.is_empty());
        let same_system = host == Platform::Linux
            && theirs == Platform::Linux
            && machine.is_some()
            && machine == peer::identity(Path::new(""))["machine"].as_str()
            && hello["distro"].as_str() == own_distro.as_deref();
        let platform = match (&theirs, distro) {
            (Platform::Linux, Some(d)) if host == Platform::Windows => Platform::Wsl(d.to_string()),
            _ => theirs,
        };
        View { name: p.name.clone(), platform, same_system, host, own_distro }
    }

    /// The peer's folder as this side opens it, if it can.
    fn path(&self, theirs: &str) -> Option<String> {
        use wsl_backend::path::{from_mnt, from_unc, to_mnt, unc};
        let p = match (&self.host, &self.platform) {
            (Platform::Linux, Platform::Windows) => match from_unc(theirs) {
                Some((d, p)) if Some(&d) == self.own_distro.as_ref() => p,
                Some(_) => return None, // another distro's files aren't visible from this one
                None => to_mnt(Path::new(theirs))?,
            },
            (Platform::Windows, Platform::Wsl(d)) => return Some(from_mnt(theirs).unwrap_or_else(|| unc(d, theirs)).to_string_lossy().into_owned()),
            _ if self.same_system => theirs.to_string(),
            _ => return None,
        };
        Path::new(&p).is_dir().then_some(p)
    }

    /// `known`: the folder as we had it before, (theirs, ours).
    fn row(&self, mut w: Worktree, known: Option<(String, String)>) -> Worktree {
        let name = &self.name;
        let theirs = std::mem::take(&mut w.path);
        w.path = match known {
            Some((t, ours)) if t == theirs && !ours.is_empty() => ours, // looked up before
            _ => self.path(&theirs).unwrap_or_default(),
        };
        w.peer_path = Some(theirs);
        if !w.platform.is_wsl() {
            w.platform = self.platform.clone();
        }
        w.id = peer_id(&w.id, name);
        w.slug = format!("{}@{name}", w.slug);
        w.parent = w.parent.map(|p| peer_id(&p, name));
        w.peer = Some(name.clone());
        w.wsl_path = None; // its own daemon's business
        w.unreachable = false;
        w
    }
}

/// A row from another peer of the peer, or its assistant: not ours to show.
fn wanted(w: &Worktree) -> bool {
    w.peer.is_none() && w.id != DEV_ID && w.id.contains('/') && split_peer(&w.id).is_none()
}

/// Take over what a push says. Returns how many rows the peer has now; `None`: this link was replaced.
fn apply(d: &Daemon, v: &View, no: u64, push: Push) -> Option<u32> {
    let (whole, rows) = match push {
        Push::Snapshot { snapshot, .. } => {
            update(d, &v.name, no, |l| l.info.accounts = snapshot.accounts);
            (true, snapshot.worktrees)
        }
        Push::Accounts { accounts, .. } => {
            update(d, &v.name, no, |l| l.info.accounts = accounts);
            return Some(count(&d.lock(), &v.name));
        }
        Push::Metrics { metrics, .. } => {
            let ncpu = std::thread::available_parallelism().map_or(1, |n| n.get() as u32);
            if let Some(l) = lock(&d.peers.links).get_mut(&v.name).filter(|l| l.no == no) {
                l.usage = Some((Instant::now(), peer_usage(&v.name, metrics, ncpu)));
            }
            return Some(count(&d.lock(), &v.name));
        }
        Push::Upsert { worktree, .. } => (false, vec![worktree]),
        Push::Remove { id, .. } => {
            let mut inner = d.lock();
            is_link(d, &v.name, no).then(|| d.remove(&mut inner, &peer_id(&id, &v.name)))?;
            return Some(count(&inner, &v.name));
        }
        Push::Release { id } => {
            // it's about to move or delete the folder: editors here let go of it too
            let _ = d.tx.send(Push::Release { id: peer_id(&id, &v.name) });
            return Some(count(&d.lock(), &v.name));
        }
        Push::Started { id, by } => {
            let by = if by.contains('/') { peer_id(&by, &v.name) } else { by };
            let _ = d.tx.send(Push::Started { id: peer_id(&id, &v.name), by });
            return Some(count(&d.lock(), &v.name));
        }
        _ => return Some(count(&d.lock(), &v.name)),
    };
    let known: HashMap<String, (String, String)> =
        d.lock().worktrees.values().filter(|w| w.peer.as_deref() == Some(&v.name)).map(|w| (w.id.clone(), (w.peer_path.clone().unwrap_or_default(), w.path.clone()))).collect();
    // looking at the disk (through /mnt, for one) stays outside the lock
    let rows: Vec<Worktree> = rows
        .into_iter()
        .filter(wanted)
        .map(|w| {
            let known = known.get(&peer_id(&w.id, &v.name)).cloned();
            v.row(w, known)
        })
        .collect();
    let mut inner = d.lock();
    if !is_link(d, &v.name, no) {
        return None;
    }
    if whole {
        drop_rows(d, &mut inner, &v.name, &rows.iter().map(|w| w.id.clone()).collect());
    }
    for mut w in rows {
        w.group = inner.store.membership.get(&w.id).cloned();
        if let Some(p) = inner.store.parents.get(&w.id) {
            w.parent = Some(p.clone()); // a delegator of ours started it
        }
        d.upsert(&mut inner, w);
    }
    Some(count(&inner, &v.name))
}

/// Its share of this computer: it counts in its own cores, of which WSL may have fewer.
fn peer_usage(name: &str, m: Metrics, ncpu: u32) -> PeerUsage {
    let scale = if m.ncpu > 0 { m.ncpu as f64 / ncpu.max(1) as f64 } else { 1.0 };
    let busiest = m.per_session.first().cloned().map(|s| SessionUsage { cpu_pct: s.cpu_pct * scale, ..s });
    PeerUsage { name: name.into(), sessions: m.per_session.len() as u32, cpu_pct: m.per_session.iter().map(|s| s.cpu_pct).sum::<f64>() * scale, mem_mb: m.mem_mb, busiest }
}

fn is_link(d: &Daemon, name: &str, no: u64) -> bool {
    lock(&d.peers.links).get(name).is_some_and(|l| l.no == no)
}

fn count(inner: &Inner, name: &str) -> u32 {
    inner.worktrees.values().filter(|w| w.peer.as_deref() == Some(name)).count() as u32
}

// --- requests about them ------------------------------------------------------------------------------

/// Answer a request about a peer's worktree by asking the peer. `None`: it's about this side.
pub(super) async fn forward(d: &Arc<Daemon>, req: &Request, from_peer: bool) -> Option<Result<Value>> {
    let key = match req.method.as_str() {
        method::SESSION_STOP | method::WORKTREE_REMOVE | method::WORKTREE_ARCHIVE | method::FLEET_DESCRIBE | method::FLEET_READ_FILE => "id",
        method::REFRESH => {
            if req.params.get("id").and_then(Value::as_str).is_none() {
                if !from_peer {
                    refresh_all(d);
                }
                return None;
            }
            "id"
        }
        method::WORKTREE_PARENT => "worktree",
        _ => return None,
    };
    let (name, id) = split_peer(req.params.get(key).and_then(Value::as_str)?).map(|(p, id)| (p.to_string(), id))?;
    if from_peer {
        return Some(Err(anyhow!("'{id}' belongs to a peer of this side; ask that one")));
    }
    let mut params = req.params.clone();
    params[key] = json!(id);
    if req.method == method::WORKTREE_PARENT {
        match params["parent"].as_str().map(|p| split_peer(p).map(|(n, id)| (n.to_string(), id))) {
            // one of its own delegators
            Some(Some((n, parent))) if n == name => params["parent"] = json!(parent),
            Some(Some(_)) => return Some(Err(anyhow!("a delegator on one peer can't have a worktree on another"))),
            // one of ours: noted here
            Some(None) => return None,
            None => {
                let ours = req.params["worktree"].as_str().is_some_and(|w| d.lock().store.parents.contains_key(w));
                if ours {
                    return None;
                }
            }
        }
    }
    let (d, method) = (d.clone(), req.method.clone());
    Some(tokio::task::spawn_blocking(move || ask(&d, &name, &method, params)).await.unwrap_or_else(|e| Err(anyhow!("{e}"))))
}

fn ask(d: &Daemon, name: &str, method: &str, params: Value) -> Result<Value> {
    let (peer, conn) = d.peers.conn(name)?;
    let r = if matches!(method, method::WORKTREE_REMOVE | method::WORKTREE_ARCHIVE) {
        // these take long enough to hold up everything else on the shared connection
        let mut w = Wire::open(&peer)?;
        w.hello("cli", &d.dev).and_then(|_| w.request(method, params, SLOW_TIMEOUT))
    } else {
        conn.call(method, &params, CALL_TIMEOUT)
    };
    r.map_err(|e| anyhow!("{name}: {e:#}"))
}

fn refresh_all(d: &Daemon) {
    for l in lock(&d.peers.links).values() {
        if let Some(c) = &l.conn {
            let _ = c.tx.send(request_line(2, method::REFRESH, &json!({})));
        }
    }
}

/// Hand over the approved messages for a peer's worktrees. Its daemon delivers them when the agent's
/// turn ends; until it is connected they stay queued here.
pub(super) fn relay_messages(d: &Arc<Daemon>, name: &str) {
    let Ok((_, conn)) = d.peers.conn(name) else { return };
    let due: Vec<_> = d.lock().store.messages.iter().filter(|m| m.state == MessageState::Queued && split_peer(&m.to).is_some_and(|(p, _)| p == name)).cloned().collect();
    if due.is_empty() {
        return;
    }
    let d = d.clone();
    std::thread::spawn(move || {
        let me = peer::instance(&d.dev);
        for m in due {
            let Some((_, to)) = split_peer(&m.to) else { continue };
            let r = conn.call(method::MESSAGE_RELAY, &json!({ "from": m.from, "to": to, "body": m.body, "instance": me, "key": m.id.to_string() }), CALL_TIMEOUT);
            let state = match &r {
                Ok(_) => Some(MessageState::Delivered),
                Err(e) if e.to_string().contains("no worktree") => Some(MessageState::Expired),
                Err(_) => None,
            };
            if let Err(e) = r {
                eprintln!("[{}] message #{} to {}: {e:#}", now(), m.id, m.to);
            }
            super::messages::relayed(&d, m.id, state);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wt(id: &str) -> Worktree {
        let (slug, name) = id.split_once('/').unwrap_or((id, ""));
        Worktree { id: id.into(), slug: slug.into(), name: name.into(), path: format!("/home/u/dev/worktrees/{id}"), platform: Platform::Linux, ..Default::default() }
    }

    fn view(host: Platform, platform: Platform) -> View {
        View { name: "side".into(), platform, same_system: false, host, own_distro: Some("Ubuntu".into()) }
    }

    #[test]
    fn a_peer_only_hears_about_our_own() {
        let mirrored = Worktree { peer: Some("x".into()), ..wt("app@x/a") };
        let s = Snapshot { worktrees: vec![wt("app/a"), mirrored.clone(), wt(DEV_ID)], ..Default::default() };
        let Some(Push::Snapshot { snapshot, .. }) = for_peer(Push::Snapshot { rev: 1, snapshot: s }) else { panic!() };
        assert_eq!(snapshot.worktrees.iter().map(|w| w.id.as_str()).collect::<Vec<_>>(), ["app/a"]);
        assert!(for_peer(Push::Upsert { rev: 1, worktree: mirrored }).is_none());
        assert!(for_peer(Push::Remove { rev: 1, id: "app@x/a".into() }).is_none());
        assert!(for_peer(Push::Remove { rev: 1, id: "app/a@b".into() }).is_some());
        assert!(for_peer(Push::Accounts { rev: 1, accounts: vec![] }).is_some());
        assert!(for_peer(Push::Peers { rev: 1, peers: vec![] }).is_none());
        let theirs = Metrics { peers: vec![PeerUsage::default()], ..Default::default() };
        assert!(matches!(for_peer(Push::Metrics { rev: 1, metrics: theirs }), Some(Push::Metrics { metrics, .. }) if metrics.peers.is_empty()));
        assert!(wanted(&wt("app/a")) && !wanted(&wt("app@x/a")) && !wanted(&wt(DEV_ID)));
    }

    #[test]
    fn usage_is_in_shares_of_this_computer() {
        let s = |w: &str, cpu_pct| SessionUsage { worktree: w.into(), cpu_pct, ..Default::default() };
        let u = peer_usage("side", Metrics { ncpu: 8, mem_mb: 900, per_session: vec![s("app/a", 40.0), s("app/b", 10.0)], ..Default::default() }, 16);
        assert_eq!((u.sessions, u.cpu_pct, u.mem_mb, u.busiest.unwrap().cpu_pct), (2, 25.0, 900, 20.0));
    }

    #[test]
    fn rows_carry_the_peer_in_id_and_slug() {
        let v = view(Platform::Windows, Platform::Wsl("Ubuntu".into()));
        let w = v.row(Worktree { parent: Some("delegate/app".into()), ..wt("app/feat/x") }, None);
        assert_eq!((w.id.as_str(), w.slug.as_str(), w.name.as_str()), ("app@side/feat/x", "app@side", "feat/x"));
        assert_eq!(w.id, format!("{}/{}", w.slug, w.name));
        assert_eq!(w.parent.as_deref(), Some("delegate@side/app"));
        assert_eq!(w.platform, Platform::Wsl("Ubuntu".into()));
        assert_eq!(w.path, r"\\wsl.localhost\Ubuntu\home\u\dev\worktrees\app\feat\x");
    }

    #[test]
    fn paths_that_cant_be_reached_are_empty() {
        let v = view(Platform::Linux, Platform::Windows);
        for theirs in [r"Z:\no\such", r"\\wsl.localhost\Debian\home\u\x", r"\\wsl.localhost\Ubuntu\no\such"] {
            assert_eq!(v.path(theirs), None, "{theirs}");
        }
        let here = std::env::temp_dir().canonicalize().unwrap();
        #[cfg(unix)]
        assert_eq!(v.path(&wsl_backend::path::unc("Ubuntu", &here.to_string_lossy()).to_string_lossy()), Some(here.to_string_lossy().into()));
        // two Linux systems that aren't the same one
        assert_eq!(view(Platform::Linux, Platform::Linux).path(&here.to_string_lossy()), None);
        assert_eq!(view(Platform::Windows, Platform::Wsl("U".into())).path("/mnt/c/dev/x").as_deref(), Some(r"C:\dev\x"));
    }

    #[test]
    fn finds_the_distro_a_command_goes_through() {
        let c = |s: &str| s.split(' ').map(String::from).collect::<Vec<_>>();
        let distro = |command: Vec<String>| Peer { name: "x".into(), command }.wsl_distro().map(String::from);
        assert_eq!(distro(c("wsl.exe -d Ubuntu --exec /x/wtd bridge")).as_deref(), Some("Ubuntu"));
        assert_eq!(distro(c(r"C:\Windows\System32\wsl.exe --distribution Deb --exec x")).as_deref(), Some("Deb"));
        assert_eq!(distro(c("/mnt/c/x/wtd.exe bridge -d y")), None);
    }
}
