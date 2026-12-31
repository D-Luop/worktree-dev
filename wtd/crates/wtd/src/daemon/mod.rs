//! `wtd daemon start|stop|status|run`: the resident fleet service.
//!
//! Holds fleet state in memory and pushes changes to subscribers over the pipe. Spawns processes only
//! for `git status` (debounced, per worktree, at most 2 at a time); everything else is in-process.

pub mod git;
pub mod scan;
pub mod health;
mod host;
pub mod merged;
mod messages;
mod mouse;
mod peer;
#[cfg_attr(windows, path = "pty_windows.rs")]
#[cfg_attr(unix, path = "pty_unix.rs")]
mod pty;
mod resources;
mod resume;
mod revive;
mod store;
mod stale;
mod update;
mod watch;
pub(crate) mod usage;

use std::collections::{BTreeMap, HashMap};
use std::fs::OpenOptions;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{broadcast, mpsc, Notify, Semaphore};
use wtd_core::model::{split_peer, Account, DiskUsage, GitState, Group, Metrics, Snapshot, Worktree, DEV_ID};
use wtd_core::protocol::{method, HookParams, Push, Request, Response, ServerLine, SessionParams, PROTOCOL_VERSION};

use crate::{client::Client, ipc, paths, sys};

const SCAN_EVERY: Duration = Duration::from_secs(10);
const USAGE_EVERY: Duration = Duration::from_secs(60);
const METRICS_EVERY: Duration = Duration::from_secs(2);
/// Disk usage is recomputed this often while someone watches metrics (or on request).
const DISK_EVERY: Duration = Duration::from_secs(600);
/// After hook activity, wait this long for quiet before `git status`…
const GIT_DEBOUNCE: Duration = Duration::from_secs(2);
/// …but never longer than this after the first event of a burst.
const GIT_MAX_DELAY: Duration = Duration::from_secs(10);
// file watchers drive refreshes; these sweeps are only a backstop (missed events, external git ops)
const GIT_SWEEP_LIVE: Duration = Duration::from_secs(300);
const GIT_SWEEP_IDLE: Duration = Duration::from_secs(900);
const GIT_CONCURRENCY: usize = 2;
/// Lines (or attach frames) queued for one connection. A client that stops reading stalls its own
/// forwarder at this point, and the broadcast behind it lags instead of the daemon buffering forever.
const OUT_QUEUE: usize = 256;
/// Pushes kept for a subscriber that falls behind (each holds its copy until it reads it); past this
/// it gets a fresh snapshot instead.
const PUSH_BACKLOG: usize = 256;
/// While shedding load, one metrics sample in this many ticks.
const SHED_SAMPLE_EVERY: u32 = 5;

pub fn main(args: &[String]) -> Result<i32> {
    match args.first().map(String::as_str) {
        Some("start") => start(),
        Some("stop") => stop(args.iter().any(|a| a == "--force" || a == "-f"), here(args)),
        Some("restart") => {
            // theirs first: with ours down, nothing would start them again
            let failed = if here(args) { vec![] } else { crate::peer::both::restart(&paths::dev_root()?) };
            stop_daemon(true, true)?;
            start()?;
            Ok(report("restart", &failed))
        }
        Some("status") => status(),
        Some("run") => run_foreground(),
        _ => bail!("usage: wtd daemon start|stop|restart|status|run   (connected installs in WSL stop and restart with it; --here leaves them alone)"),
    }
}

fn here(args: &[String]) -> bool {
    args.iter().any(|a| a == "--here")
}

fn report(what: &str, failed: &[String]) -> i32 {
    for f in failed {
        eprintln!("couldn't {what} the daemon on {f}");
    }
    i32::from(!failed.is_empty())
}

fn start() -> Result<i32> {
    let _ = std::fs::remove_file(held_off(&paths::dev_root()?));
    if let Some(mut c) = Client::connect()? {
        let _ = c.request(method::PEER_RETRY, json!({})); // one of them may be down
        println!("daemon already running");
        return Ok(0);
    }
    launch()?;
    println!("daemon started");
    Ok(0)
}

fn held_off(dev: &std::path::Path) -> PathBuf {
    paths::state_dir(dev).join("daemon-stopped")
}

/// The user stopped the daemon (or an update is replacing it): a peer that asks for it must not bring it
/// back. `wtd daemon start` clears this.
pub fn hold_off_peers() {
    if let Ok(dev) = paths::dev_root() {
        let _ = std::fs::create_dir_all(paths::state_dir(&dev));
        let _ = std::fs::write(held_off(&dev), "");
    }
}

pub fn stopped_by_user(dev: &std::path::Path) -> bool {
    held_off(dev).exists()
}

/// Start the daemon and wait until it answers. Prints nothing.
pub fn launch() -> Result<()> {
    let dev = paths::dev_root()?;
    let state = paths::state_dir(&dev);
    std::fs::create_dir_all(&state)?;
    let log_path = state.join("daemon.log");
    let log = OpenOptions::new().create(true).append(true).open(&log_path)?;
    let mut cmd = Command::new(std::env::current_exe()?);
    cmd.args(["daemon", "run"]).stdin(Stdio::null()).stdout(log.try_clone()?).stderr(log);
    sys::spawn_detached(&mut cmd).context("starting the daemon")?;
    for _ in 0..100 {
        if Client::connect()?.is_some() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    bail!("daemon didn't come up; see {}", log_path.display())
}

fn stop(force: bool, here: bool) -> Result<i32> {
    let dev = paths::dev_root()?;
    if !force && !here {
        let theirs: Vec<String> = crate::peer::both::followers(&dev).into_iter().map(|p| p.name).collect();
        let rows = Client::connect()?.and_then(|mut c| c.request(method::FLEET_LIST, json!({})).ok()).unwrap_or_default();
        let n = rows.as_array().into_iter().flatten().filter(|w| w["hosted"] == true && w["peer"].as_str().is_some_and(|p| theirs.iter().any(|t| t == p))).count();
        if n > 0 {
            bail!("{n} hosted session(s) are running in WSL and would end — stop with force to confirm, or stop only this side with --here");
        }
    }
    let code = stop_daemon(force, false)?;
    if here {
        return Ok(code);
    }
    hold_off_peers(); // also when ours wasn't running
    Ok(code.max(report("stop", &crate::peer::both::stop(&dev))))
}

/// `restart`: its hosted sessions are hosted again (resumed) by the next daemon.
fn stop_daemon(force: bool, restart: bool) -> Result<i32> {
    let Some(mut c) = Client::connect()? else {
        println!("daemon not running");
        return Ok(0);
    };
    c.request(method::SHUTDOWN, json!({ "force": force, "restart": restart }))?;
    hold_off_peers();
    for _ in 0..100 {
        if Client::connect()?.is_none() {
            println!("daemon stopped");
            return Ok(0);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    bail!("daemon didn't stop")
}

fn status() -> Result<i32> {
    match Client::connect()? {
        None => {
            println!("stopped");
            Ok(3)
        }
        Some(mut c) => {
            let h = c.hello("cli")?;
            println!("running  pid {}  v{}  dev {}", h["pid"], h["version"].as_str().unwrap_or("?"), h["dev_root"].as_str().unwrap_or("?"));
            Ok(0)
        }
    }
}

fn run_foreground() -> Result<i32> {
    let dev = paths::dev_root()?;
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
    rt.block_on(serve(dev))?;
    Ok(0)
}

pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

// ---------------------------------------------------------------------------------------------------

struct Session {
    wt: String,
    kind: String,
    account: Option<String>,
    job: String,
    program: Option<String>,
    /// Set for daemon-hosted sessions (Phase 3); None for terminal sessions under `wtd run`.
    hosted: Option<Arc<host::Hosted>>,
}

#[derive(Clone, Copy)]
struct GitDue {
    due: Instant,
    first: Instant,
}

#[derive(Default)]
struct Inner {
    rev: u64,
    worktrees: BTreeMap<String, Worktree>,
    /// Keyed by connection id: a session lives exactly as long as its `wtd run` connection.
    sessions: HashMap<u64, Session>,
    accounts: Vec<Account>,
    metrics: Option<Metrics>,
    metrics_subs: usize,
    git_due: HashMap<String, GitDue>,
    git_running: HashMap<String, ()>,
    /// Previous sample, for CPU and I/O deltas (taken out while a sample runs).
    sampler: Option<resources::Sampler>,
    disk: Option<DiskUsage>,
    /// Groups, membership, messages (persisted).
    store: store::Store,
    /// Sessions to continue after a usage limit, and the `automation` switches.
    auto: resume::State,
    /// Hosted sessions booked to come back after a restart, and lost ones.
    revive: revive::State,
    merged: merged::State,
}

struct Daemon {
    dev: PathBuf,
    inner: Mutex<Inner>,
    tx: broadcast::Sender<Push>,
    next_conn: AtomicU64,
    /// worktree id → its file watcher (dropping it releases the directory handles)
    watchers: Mutex<HashMap<String, notify::RecommendedWatcher>>,
    updates: update::Updates,
    platforms: Mutex<crate::platforms::Cache>,
    /// Sample now: the first metrics subscriber arrived.
    metrics_wake: Notify,
    /// Rescan disk usage now.
    disk_wake: Notify,
    /// Where the docs site is served, if it is.
    docs_port: Option<u16>,
    peers: peer::Peers,
    health: health::Health,
}

impl Daemon {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Insert/replace a worktree and push it if anything changed. Call with the lock held.
    fn upsert(&self, inner: &mut Inner, mut wt: Worktree) {
        // a peer's row says so itself: its logins and its sessions aren't ours
        if wt.peer.is_none() {
            if wt.status == wtd_core::status::Status::Limited && wt.limit_resets_at == 0 {
                wt.limit_resets_at = usage::limit_reset(&inner.accounts, wt.account.as_deref().unwrap_or("default"));
            }
            wt.resume_at = resume::planned(inner, &wt);
            wt.resumed_at = inner.revive.resumed.get(&wt.id).copied().unwrap_or(0);
            wt.lost_at = inner.revive.book.lost.get(&wt.id).copied().unwrap_or(0);
        }
        if inner.worktrees.get(&wt.id) == Some(&wt) {
            return;
        }
        inner.rev += 1;
        inner.worktrees.insert(wt.id.clone(), wt.clone());
        let _ = self.tx.send(Push::Upsert { rev: inner.rev, worktree: wt });
    }

    /// Release a worktree's file watch (before moving/removing it, or once it's gone).
    fn unwatch(&self, id: &str) {
        self.watchers.lock().unwrap_or_else(|p| p.into_inner()).remove(id);
    }

    fn remove(&self, inner: &mut Inner, id: &str) {
        if inner.worktrees.remove(id).is_some() {
            inner.rev += 1;
            inner.git_due.remove(id);
            let _ = self.tx.send(Push::Remove { rev: inner.rev, id: id.into() });
        }
    }

    fn snapshot(&self, inner: &Inner) -> Snapshot {
        Snapshot {
            rev: inner.rev,
            dev_root: self.dev.to_string_lossy().into(),
            worktrees: inner.worktrees.values().cloned().collect(),
            accounts: inner.accounts.clone(),
            metrics: inner.metrics.clone(),
            groups: inner.store.groups.clone(),
            messages: inner.store.open_messages(),
            peers: self.peers.infos(),
        }
    }

    /// Write the store and push the group list. Call with the lock held after a group change.
    fn groups_changed(&self, inner: &mut Inner) {
        if let Err(e) = inner.store.save(&self.dev) {
            eprintln!("[{}] saving store: {e}", now());
        }
        inner.rev += 1;
        let _ = self.tx.send(Push::Groups { rev: inner.rev, groups: inner.store.groups.clone() });
    }

    /// Set a worktree's group and parent fields from the store and push it.
    fn apply_membership(&self, inner: &mut Inner, id: &str) {
        let g = inner.store.membership.get(id).cloned();
        let parent = inner.store.parents.get(id).cloned();
        if let Some(mut wt) = inner.worktrees.get(id).cloned() {
            wt.group = g;
            wt.parent = parent;
            self.upsert(inner, wt);
        }
    }

    /// Recompute a worktree's `live`/`account` from the registered sessions.
    fn refresh_liveness(&self, inner: &mut Inner, id: &str) {
        let Some(mut wt) = inner.worktrees.get(id).cloned() else { return };
        let s = inner.sessions.values().find(|s| s.wt == id && s.kind != "review" && s.kind != "ask");
        wt.live = s.is_some();
        wt.account = s.map(|s| s.account.clone().unwrap_or_else(|| "default".into()));
        wt.program = s.and_then(|s| s.program.clone());
        wt.hosted = s.is_some_and(|s| s.hosted.is_some());
        self.upsert(inner, wt);
    }

    fn schedule_git(inner: &mut Inner, id: &str, debounced: bool) {
        if split_peer(id).is_some() {
            return; // its own daemon does
        }
        let now = Instant::now();
        let e = inner.git_due.entry(id.to_string()).or_insert(GitDue { due: now, first: now });
        if debounced {
            if e.due > now + GIT_DEBOUNCE || e.first + GIT_MAX_DELAY < now {
                // fresh burst (or a far-future sweep entry): start the debounce window now
                *e = GitDue { due: now + GIT_DEBOUNCE, first: now };
            } else {
                e.due = (now + GIT_DEBOUNCE).min(e.first + GIT_MAX_DELAY);
            }
        } else {
            *e = GitDue { due: now, first: now };
        }
    }

    fn worktree_id_for(&self, dir: &str) -> Option<String> {
        paths::resolve_worktree(&self.dev, &paths::normalize(dir)).map(|r| r.id)
    }
}

async fn serve(dev: PathBuf) -> Result<()> {
    let mut listener = ipc::Listener::bind().context("another wtd daemon is already running")?;

    health::install_panic_hook();
    let unclean = health::previous_exit(&dev, sys::boot_time());
    let (tx, _) = broadcast::channel(PUSH_BACKLOG);
    let mut inner = Inner { store: store::Store::load(&dev), ..Default::default() };
    inner.revive.book = revive::Book::load(&dev);
    let revive = !inner.revive.book.hosted.is_empty();
    let d = Arc::new(Daemon { dev: dev.clone(), inner: Mutex::new(inner), tx, next_conn: AtomicU64::new(1), watchers: Mutex::new(HashMap::new()), updates: Default::default(), platforms: Default::default(), metrics_wake: Notify::new(), disk_wake: Notify::new(), docs_port: crate::docs::start(&dev).await, peers: Default::default(), health: Default::default() });
    eprintln!("[{}] wtd daemon {} up: pid {}, dev {}", now(), env!("CARGO_PKG_VERSION"), std::process::id(), dev.display());
    match &unclean {
        Some(u) if u.rebooted => eprintln!("[{}] the machine restarted since the previous daemon (last alive {}s earlier)", now(), now() - u.last_beat),
        Some(u) => eprintln!("[{}] the previous daemon ended without shutting down (last alive {}s earlier)", now(), now() - u.last_beat),
        None => {}
    }

    resume::reload(&d);
    crate::messages::forget_auto_approve(&dev);
    messages::release_family(&d);
    rescan(&d).await;
    tokio::spawn(scan_loop(d.clone()));
    tokio::spawn(git_loop(d.clone()));
    tokio::spawn(usage_loop(d.clone()));
    tokio::spawn(metrics_loop(d.clone()));
    tokio::spawn(disk_loop(d.clone()));
    tokio::spawn(jobs_loop(d.clone()));
    tokio::spawn(tickets_loop(d.clone()));
    tokio::spawn(update::update_loop(d.clone()));
    tokio::spawn(peer::peers_loop(d.clone()));
    tokio::spawn(merged::run(d.clone()));
    tokio::spawn(resume::run(d.clone()));
    tokio::spawn(stale::run(d.clone()));
    tokio::spawn(daylog_loop(d.clone()));
    tokio::spawn(health::run(d.clone()));
    if revive {
        tokio::spawn(revive::run(d.clone(), unclean.map_or_else(now, |u| u.last_beat)));
    }
    // a test daemon (own pipe) must not start the real tray
    if std::env::var_os("WTD_PIPE").is_none() {
        tokio::spawn(tray_loop());
    }

    loop {
        let conn = listener.accept().await?;
        let d = d.clone();
        tokio::spawn(async move {
            if let Err(e) = handle(d, conn).await {
                eprintln!("[{}] connection error: {e:#}", now());
            }
        });
    }
}

fn line(msg: &ServerLine) -> Vec<u8> {
    let mut s = serde_json::to_vec(msg).unwrap_or_default();
    s.push(b'\n');
    s
}

async fn handle(d: Arc<Daemon>, conn: ipc::ServerStream) -> Result<()> {
    let id = d.next_conn.fetch_add(1, Ordering::Relaxed);
    let (r, mut w) = tokio::io::split(conn);
    let (out, mut out_rx) = mpsc::channel::<Vec<u8>>(OUT_QUEUE);
    let writer = tokio::spawn(async move {
        while let Some(l) = out_rx.recv().await {
            if w.write_all(&l).await.is_err() {
                break;
            }
        }
    });

    let mut forwarder: Option<tokio::task::JoinHandle<()>> = None;
    let metrics_on = Arc::new(AtomicBool::new(false));
    let mut counted = false;
    let mut from_peer = false; // another daemon
    let mut attach_to: Option<(Arc<host::Hosted>, bool, u16, u16)> = None;
    let mut lines = BufReader::new(r).lines();
    while let Some(l) = lines.next_line().await? {
        if l.trim().is_empty() {
            continue;
        }
        let req: Request = match serde_json::from_str(&l) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("[{}] bad request: {e}: {l}", now());
                continue;
            }
        };
        let rid = req.id;
        let mut start_sub = false;
        from_peer |= req.method == method::HELLO && req.params.get("client").and_then(Value::as_str) == Some("peer");
        let result = match req.method.as_str() {
            method::SUBSCRIBE => {
                watch_metrics(&d, &metrics_on, &mut counted, req.params.get("metrics").and_then(Value::as_bool).unwrap_or(false));
                start_sub = forwarder.is_none();
                Ok(json!({}))
            }
            method::METRICS_WATCH => {
                watch_metrics(&d, &metrics_on, &mut counted, req.params.get("on").and_then(Value::as_bool).unwrap_or(true));
                Ok(json!({}))
            }
            method::SESSION_SPAWN | method::SESSION_ATTACH => {
                let known = d.worktree_id_for(req.params.get("dir").and_then(Value::as_str).unwrap_or(""));
                if known.is_some_and(|w| !d.lock().worktrees.contains_key(&w)) {
                    rescan(&d).await; // a worktree created moments ago
                }
                match host::open(&d, &req.method, &req.params) {
                    Ok((h, info, created)) => {
                        let c = req.params.get("cols").and_then(Value::as_u64).unwrap_or(120) as u16;
                        let r = req.params.get("rows").and_then(Value::as_u64).unwrap_or(30) as u16;
                        attach_to = Some((h, created, c, r));
                        Ok(info)
                    }
                    Err(e) => Err(e),
                }
            }
            _ => match peer::forward(&d, &req, from_peer).await {
                Some(r) => r,
                None => dispatch(&d, id, &req, &out).await,
            },
        };
        if let Some(rid) = rid {
            let resp = match result {
                Ok(v) => Response { id: rid, result: Some(v), error: None },
                Err(e) => Response { id: rid, result: None, error: Some(format!("{e:#}")) },
            };
            let _ = out.send(line(&ServerLine::Response(resp))).await;
        }
        // after the response, so a client that waits for it never skips past the snapshot
        if start_sub {
            forwarder = Some(subscribe(&d, out.clone(), metrics_on.clone(), from_peer).await);
        }
        if attach_to.is_some() {
            break; // the rest of this connection is the binary attach stream
        }
    }
    if let Some((h, created, c, r)) = attach_to {
        host::attach(h, created, c, r, lines.into_inner(), out.clone()).await;
    }

    // disconnected
    if let Some(f) = forwarder {
        f.abort();
    }
    {
        let mut inner = d.lock();
        if counted {
            inner.metrics_subs = inner.metrics_subs.saturating_sub(1);
        }
        if let Some(s) = inner.sessions.remove(&id) {
            d.refresh_liveness(&mut inner, &s.wt);
            Daemon::schedule_git(&mut inner, &s.wt, true);
        }
    }
    drop(out);
    let _ = writer.await;
    Ok(())
}

/// Turn this connection's metrics pushes on or off; sampling runs while any connection has them on.
fn watch_metrics(d: &Daemon, flag: &AtomicBool, counted: &mut bool, on: bool) {
    flag.store(on, Ordering::Relaxed);
    if on == *counted {
        return;
    }
    *counted = on;
    let mut inner = d.lock();
    if on {
        inner.metrics_subs += 1;
        if inner.metrics_subs == 1 {
            d.metrics_wake.notify_one();
        }
        if inner.disk.is_none() {
            d.disk_wake.notify_one();
        }
    } else {
        inner.metrics_subs = inner.metrics_subs.saturating_sub(1);
    }
}

/// Send a snapshot, then forward every later push. Snapshot + subscribe happen under one lock so no
/// change can slip between them.
async fn subscribe(d: &Arc<Daemon>, out: mpsc::Sender<Vec<u8>>, metrics: Arc<AtomicBool>, to_peer: bool) -> tokio::task::JoinHandle<()> {
    let (mut rx, snap) = {
        let inner = d.lock();
        (d.tx.subscribe(), d.snapshot(&inner))
    };
    let send = move |p: Push| {
        let out = out.clone();
        async move {
            match if to_peer { peer::for_peer(p) } else { Some(p) } {
                Some(p) => out.send(line(&ServerLine::Push(p))).await.is_ok(),
                None => true,
            }
        }
    };
    let sent = send(Push::Snapshot { rev: snap.rev, snapshot: snap }).await;
    let d = d.clone();
    tokio::spawn(async move {
        if !sent {
            return;
        }
        loop {
            match rx.recv().await {
                Ok(Push::Metrics { .. }) if !metrics.load(Ordering::Relaxed) => continue,
                Ok(p) => {
                    if !send(p).await {
                        break;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    let snap = d.snapshot(&d.lock());
                    if !send(Push::Snapshot { rev: snap.rev, snapshot: snap }).await {
                        break;
                    }
                }
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    })
}

async fn dispatch(d: &Arc<Daemon>, conn: u64, req: &Request, out: &mpsc::Sender<Vec<u8>>) -> Result<Value> {
    let p = &req.params;
    match req.method.as_str() {
        method::HELLO => {
            if let Some(dir) = p.get("custom").and_then(Value::as_str) {
                crate::custom::remember_shared(&d.dev, dir);
            }
            let mut v = json!({
                "protocol": PROTOCOL_VERSION,
                "version": env!("CARGO_PKG_VERSION"),
                "dev_root": d.dev.to_string_lossy(),
                "pid": std::process::id(),
                "docs": d.docs_port.map(|p| json!({ "url": crate::docs::base_url(p) })),
            });
            if let (Some(v), Value::Object(id)) = (v.as_object_mut(), crate::peer::identity(&d.dev)) {
                v.extend(id);
            }
            Ok(v)
        }
        method::PEER_LIST => Ok(serde_json::to_value(d.peers.infos())?),
        method::PEER_RETRY => {
            d.peers.retry(p.get("name").and_then(Value::as_str));
            Ok(json!({}))
        }
        method::CLI_RUN => {
            let (dev, p) = (d.dev.clone(), p.clone());
            tokio::task::spawn_blocking(move || crate::peer::remote::serve_run(&dev, &p)).await?
        }
        method::MESSAGE_RELAY => messages::relay(d, p),
        method::FLEET_DESCRIBE | method::FLEET_READ_FILE => {
            let id = p.get("id").and_then(Value::as_str).context("missing id")?;
            let wt = d.lock().worktrees.get(id).cloned().with_context(|| format!("no worktree '{id}'"))?;
            let file = if req.method == method::FLEET_READ_FILE { Some(p.get("path").and_then(Value::as_str).context("missing path")?.to_string()) } else { None };
            Ok(json!(tokio::task::spawn_blocking(move || match file {
                Some(f) => crate::mcp::read_confined(std::path::Path::new(&wt.path), &f),
                None => crate::mcp::get(&wt, None),
            })
            .await??))
        }
        method::HOOK => {
            let h: HookParams = serde_json::from_value(p.clone())?;
            let Some(id) = d.worktree_id_for(&h.dir) else { return Ok(Value::Null) };
            let known = {
                let mut inner = d.lock();
                resume::on_hook(&mut inner, &id, &h);
                if h.event == "wip" {
                    inner.store.reopened.insert(id.clone(), now());
                    let _ = inner.store.save(&d.dev);
                }
                match inner.worktrees.get(&id).cloned() {
                    Some(mut wt) => {
                        wt.status = h.status;
                        wt.limit_resets_at = h.resets_at;
                        wt.last_activity = now();
                        d.upsert(&mut inner, wt);
                        Daemon::schedule_git(&mut inner, &id, true);
                        true
                    }
                    None => false,
                }
            };
            if known && h.status == wtd_core::status::Status::Input {
                messages::deliver_next(d, &id);
            }
            if !known {
                rescan(d).await; // a worktree we haven't seen yet (just created)
            }
            Ok(Value::Null)
        }
        method::SESSION_REGISTER => {
            let s: SessionParams = serde_json::from_value(p.clone())?;
            let id = d.worktree_id_for(&s.dir).with_context(|| format!("{} is not a worktree-dev worktree", s.dir))?;
            if !d.lock().worktrees.contains_key(&id) {
                rescan(d).await;
            }
            let mut inner = d.lock();
            if s.kind != "review" && s.kind != "ask" {
                revive::found(&d.dev, &mut inner, &id);
            }
            inner.sessions.insert(conn, Session { wt: id.clone(), kind: s.kind, account: s.account, job: s.job, program: s.program, hosted: None });
            let _ = out; // the session's own connection; `terminate` is pushed on it via session.stop
            d.refresh_liveness(&mut inner, &id);
            Ok(json!({}))
        }
        method::SESSION_STOP => {
            let id = p.get("id").and_then(Value::as_str).context("missing id")?.to_string();
            Ok(json!({ "stopped": stop_sessions(d, &id) }))
        }
        method::WORKTREE_REMOVE | method::WORKTREE_ARCHIVE => {
            let id = p.get("id").and_then(Value::as_str).context("missing id")?.to_string();
            let (slug, name) = id.split_once('/').map(|(a, b)| (a.to_string(), b.to_string())).context("id must be <slug>/<name>")?;
            // editors close their terminals / tabs / watches in the folder (on Windows any of those
            // blocks the move or delete), then the session's process tree goes
            let editors = d.tx.send(Push::Release { id: id.clone() }).unwrap_or(0) > 0;
            let stopped = stop_sessions(d, &id) > 0;
            if editors || stopped {
                tokio::time::sleep(Duration::from_millis(900)).await; // let them release the folder
            }
            d.unwatch(&id);
            let dev = d.dev.clone();
            let archive = req.method == method::WORKTREE_ARCHIVE;
            let force = p.get("force").and_then(Value::as_bool).unwrap_or(false);
            let branch = p.get("branch").and_then(Value::as_bool).unwrap_or(false);
            let res = tokio::task::spawn_blocking(move || -> Result<Value> {
                if archive {
                    Ok(json!({ "path": crate::wt::archive(&dev, &slug, &name)? }))
                } else {
                    Ok(json!({ "log": crate::wt::remove(&dev, &slug, &name, force, branch)? }))
                }
            })
            .await?;
            if !archive && res.is_ok() {
                let mut inner = d.lock();
                if inner.store.parents.remove(&id).is_some() {
                    let _ = inner.store.save(&d.dev);
                }
            }
            rescan(d).await;
            res
        }
        method::RESOURCES_DISK_REFRESH => {
            d.disk_wake.notify_one();
            Ok(json!({}))
        }
        method::FLEET_LIST => Ok(serde_json::to_value(d.lock().worktrees.values().cloned().collect::<Vec<_>>())?),
        method::FLEET_GET => {
            let id = p.get("id").and_then(Value::as_str).context("missing id")?;
            let wt = d.lock().worktrees.get(id).cloned().with_context(|| format!("no worktree '{id}'"))?;
            Ok(serde_json::to_value(wt)?)
        }
        method::REFRESH => {
            rescan(d).await;
            let mut inner = d.lock();
            match p.get("id").and_then(Value::as_str) {
                Some(id) => Daemon::schedule_git(&mut inner, id, false),
                None => {
                    let ids: Vec<String> = inner.worktrees.keys().cloned().collect();
                    for id in ids {
                        Daemon::schedule_git(&mut inner, &id, false);
                    }
                }
            }
            Ok(json!({}))
        }
        method::SHUTDOWN => {
            let hosted = d.lock().sessions.values().filter(|s| s.hosted.is_some()).count();
            if hosted > 0 && !p.get("force").and_then(Value::as_bool).unwrap_or(false) {
                bail!("{hosted} hosted session(s) are running and would end — stop with force to confirm");
            }
            let restart = p.get("restart").and_then(Value::as_bool).unwrap_or(false);
            eprintln!("[{}] {} requested ({hosted} hosted session(s) end{})", now(), if restart { "restart" } else { "shutdown" }, if restart { ", to be resumed" } else { "" });
            revive::closing(&d.dev, &mut d.lock(), restart);
            health::clean_exit(&d.dev);
            let _ = d.tx.send(Push::Shutdown);
            tokio::spawn(async {
                tokio::time::sleep(Duration::from_millis(200)).await;
                crate::peer::end_all();
                std::process::exit(0);
            });
            Ok(json!({}))
        }
        method::GROUP_CREATE => {
            let name = group_name(p)?;
            let mut inner = d.lock();
            let id = format!("g{}", inner.store.next());
            inner.store.groups.push(Group { id: id.clone(), name, collapsed: false });
            d.groups_changed(&mut inner);
            Ok(json!({ "id": id }))
        }
        method::GROUP_UPDATE => {
            let id = p.get("id").and_then(Value::as_str).context("missing id")?;
            let name = p.get("name").map(|_| group_name(p)).transpose()?;
            let mut inner = d.lock();
            let g = inner.store.groups.iter_mut().find(|g| g.id == id).with_context(|| format!("no group '{id}'"))?;
            if let Some(n) = name {
                g.name = n;
            }
            if let Some(c) = p.get("collapsed").and_then(Value::as_bool) {
                g.collapsed = c;
            }
            d.groups_changed(&mut inner);
            Ok(json!({}))
        }
        method::GROUP_DELETE => {
            let id = p.get("id").and_then(Value::as_str).context("missing id")?.to_string();
            let mut inner = d.lock();
            inner.store.groups.retain(|g| g.id != id);
            let members: Vec<String> = inner.store.membership.iter().filter(|(_, g)| **g == id).map(|(w, _)| w.clone()).collect();
            for w in &members {
                inner.store.membership.remove(w);
                d.apply_membership(&mut inner, w);
            }
            d.groups_changed(&mut inner);
            Ok(json!({ "ungrouped": members.len() }))
        }
        method::GROUP_REORDER => {
            let ids: Vec<String> = serde_json::from_value(p.get("ids").cloned().unwrap_or_default())?;
            let mut inner = d.lock();
            let mut rest = std::mem::take(&mut inner.store.groups);
            let mut ordered: Vec<Group> = ids.iter().filter_map(|id| rest.iter().position(|g| &g.id == id).map(|i| rest.remove(i))).collect();
            ordered.extend(rest); // anything not named keeps its relative order at the end
            inner.store.groups = ordered;
            d.groups_changed(&mut inner);
            Ok(json!({}))
        }
        method::GROUP_ASSIGN => {
            let wt = p.get("worktree").and_then(Value::as_str).context("missing worktree")?.to_string();
            let group = p.get("group").and_then(Value::as_str).map(String::from);
            let mut inner = d.lock();
            if !inner.worktrees.contains_key(&wt) {
                bail!("no worktree '{wt}'");
            }
            match &group {
                Some(g) if !inner.store.groups.iter().any(|x| &x.id == g) => bail!("no group '{g}'"),
                Some(g) => { inner.store.membership.insert(wt.clone(), g.clone()); }
                None => { inner.store.membership.remove(&wt); }
            }
            if let Err(e) = inner.store.save(&d.dev) {
                eprintln!("[{}] saving store: {e}", now());
            }
            d.apply_membership(&mut inner, &wt);
            Ok(json!({}))
        }
        method::WORKTREE_PARENT => {
            let wt = p.get("worktree").and_then(Value::as_str).context("missing worktree")?.to_string();
            let parent = p.get("parent").and_then(Value::as_str).map(String::from);
            check_parent(&d.dev, &wt, parent.as_deref())?; // (a peer's worktree: that it can be nested here)
            let mut inner = d.lock();
            match parent {
                Some(par) => { inner.store.parents.insert(wt.clone(), par); }
                None => { inner.store.parents.remove(&wt); }
            }
            if let Err(e) = inner.store.save(&d.dev) {
                eprintln!("[{}] saving store: {e}", now());
            }
            d.apply_membership(&mut inner, &wt);
            Ok(json!({}))
        }
        method::MESSAGE_SEND => messages::send(d, p),
        method::MESSAGE_DECIDE => messages::decide(d, p),
        method::MESSAGE_LIST => messages::list(d, p),
        method::PLATFORMS_LIST => {
            let refresh = p.get("refresh").and_then(Value::as_bool).unwrap_or(false);
            if let Some(v) = d.platforms.lock().unwrap_or_else(|p| p.into_inner()).fresh().filter(|_| !refresh) {
                return Ok(d.peers.with_platforms(v));
            }
            let v = serde_json::to_value(tokio::task::spawn_blocking(crate::platforms::detect).await?)?;
            d.platforms.lock().unwrap_or_else(|p| p.into_inner()).store(v.clone());
            Ok(d.peers.with_platforms(v))
        }
        method::UPDATE_STATUS => Ok(update::broadcast(d)),
        method::UPDATE_CHECK => {
            if p.get("wait").and_then(Value::as_bool).unwrap_or(false) {
                update::check(d).await
            } else {
                let bg = d.clone();
                tokio::spawn(async move { update::check(&bg).await });
                Ok(update::status(d))
            }
        }
        method::UPDATE_APPLY => update::apply_now(d, p.get("force").and_then(Value::as_bool).unwrap_or(false)),
        method::JOB_SCHEDULE => {
            let kind = p.get("kind").and_then(Value::as_str).context("missing kind")?.to_string();
            if kind != "review" {
                bail!("unsupported job kind '{kind}'");
            }
            let args: Vec<String> = serde_json::from_value(p.get("args").cloned().unwrap_or_default())?;
            let at = p.get("at").and_then(Value::as_i64).context("missing at")?;
            let key = p.get("key").and_then(Value::as_str).unwrap_or("").to_string();
            let mut inner = d.lock();
            inner.store.jobs.retain(|j| !(j.kind == kind && j.key == key));
            let id = inner.store.next();
            inner.store.jobs.push(store::Job { id, kind, args, at, key });
            let _ = inner.store.save(&d.dev);
            Ok(json!({ "id": id }))
        }
        method::SESSION_STARTED => {
            let s = |k: &str| p.get(k).and_then(Value::as_str).map(String::from).with_context(|| format!("missing {k}"));
            let _ = d.tx.send(Push::Started { id: s("id")?, by: s("by")? });
            Ok(json!({}))
        }
        method::AUTOMATION_REFRESH => {
            resume::reload(d);
            merged::retry_now(&mut d.lock().merged);
            let bg = d.clone();
            tokio::spawn(async move { merged::poll(&bg).await });
            Ok(json!({}))
        }
        method::JOB_CANCEL => {
            let kind = p.get("kind").and_then(Value::as_str).unwrap_or("");
            let key = p.get("key").and_then(Value::as_str).unwrap_or("");
            let mut inner = d.lock();
            let before = inner.store.jobs.len();
            inner.store.jobs.retain(|j| !(j.kind == kind && j.key == key));
            if inner.store.jobs.len() != before {
                let _ = inner.store.save(&d.dev);
            }
            Ok(json!({}))
        }
        m => bail!("unknown method '{m}'"),
    }
}

// --- background loops ------------------------------------------------------------------------------

/// Re-read the worktree list + cheap facts from disk and merge (keeping git/live/activity state).
async fn rescan(d: &Arc<Daemon>) {
    let dev = d.dev.clone();
    let found = match tokio::task::spawn_blocking(move || scan::scan(&dev)).await {
        Ok(f) => f,
        Err(_) => return,
    };
    let mut inner = d.lock();
    let mut seen = std::collections::HashSet::new();
    for mut wt in found {
        seen.insert(wt.id.clone());
        wt.group = inner.store.membership.get(&wt.id).cloned();
        wt.parent = inner.store.parents.get(&wt.id).cloned();
        match inner.worktrees.get(&wt.id) {
            Some(old) => {
                wt.git = old.git.clone();
                wt.live = old.live;
                wt.account = old.account.clone();
                wt.hosted = old.hosted;
                wt.program = old.program.clone();
                if wt.wsl_path.is_some() && wt.plan_title.is_none() {
                    wt.plan_title = old.plan_title.clone(); // its distro is stopped: not re-read
                }
                wt.last_activity = if wt.status != old.status { now() } else { old.last_activity };
            }
            None => {
                if wt.id != DEV_ID {
                    Daemon::schedule_git(&mut inner, &wt.id, false);
                }
            }
        }
        let id = wt.id.clone();
        let fresh = !inner.worktrees.contains_key(&id);
        d.upsert(&mut inner, wt);
        if fresh {
            d.refresh_liveness(&mut inner, &id);
        }
    }
    let gone: Vec<String> = inner.worktrees.keys().filter(|k| !seen.contains(*k) && split_peer(k).is_none()).cloned().collect();
    for id in &gone {
        d.remove(&mut inner, id);
    }
    messages::expire_orphans(d, &mut inner);
    // WSL worktrees aren't watched (no change notifications over UNC): hooks and git sweeps cover them
    let want: Vec<(String, PathBuf)> = inner.worktrees.values().filter(|w| w.id != DEV_ID && w.peer.is_none() && !w.platform.is_wsl()).map(|w| (w.id.clone(), PathBuf::from(&w.path))).collect();
    drop(inner);
    for id in &gone {
        d.unwatch(id);
    }
    let mut ws = d.watchers.lock().unwrap_or_else(|p| p.into_inner());
    for (id, path) in want {
        if !ws.contains_key(&id) {
            if let Some(w) = watch::watch(d, &id, &path) {
                ws.insert(id, w);
            }
        }
    }
}

async fn scan_loop(d: Arc<Daemon>) {
    let mut t = tokio::time::interval(SCAN_EVERY);
    t.tick().await;
    loop {
        t.tick().await;
        rescan(&d).await;
    }
}

/// A due `git status`: a Windows worktree's folder, or a WSL worktree's distro + Linux path.
enum GitTarget {
    Local(PathBuf),
    Wsl(String, String),
}

async fn git_loop(d: Arc<Daemon>) {
    let sem = Arc::new(Semaphore::new(GIT_CONCURRENCY));
    let mut t = tokio::time::interval(Duration::from_millis(500));
    loop {
        t.tick().await;
        let ready: Vec<(String, GitTarget)> = {
            let mut inner = d.lock();
            let now_i = Instant::now();
            let mut local_slots = sem.available_permits();
            let due: Vec<String> = inner.git_due.iter().filter(|(id, g)| g.due <= now_i && !inner.git_running.contains_key(*id)).map(|(id, _)| id.clone()).collect();
            let mut ready = vec![];
            for id in due {
                let Some(w) = inner.worktrees.get(&id) else {
                    inner.git_due.remove(&id);
                    continue;
                };
                let target = match (w.platform.distro(), &w.wsl_path) {
                    (Some(distro), Some(p)) => GitTarget::Wsl(distro.to_string(), p.clone()),
                    _ if local_slots == 0 => continue,
                    _ => {
                        local_slots -= 1;
                        GitTarget::Local(PathBuf::from(&w.path))
                    }
                };
                inner.git_due.remove(&id);
                inner.git_running.insert(id.clone(), ());
                ready.push((id, target));
            }
            ready
        };
        // WSL worktrees: one wsl.exe per distro for all of its due worktrees
        let mut batches: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
        for (id, target) in ready {
            match target {
                GitTarget::Wsl(distro, p) => batches.entry(distro).or_default().push((id, p)),
                GitTarget::Local(path) => {
                    let Ok(permit) = sem.clone().acquire_owned().await else { return };
                    let d = d.clone();
                    tokio::spawn(async move {
                        let res = tokio::task::spawn_blocking(move || git::status(&path, now())).await.ok().flatten();
                        git_done(&d, id, res);
                        drop(permit);
                    });
                }
            }
        }
        for (distro, items) in batches {
            let Ok(permit) = sem.clone().acquire_owned().await else { return };
            let d = d.clone();
            tokio::spawn(async move {
                let paths: Vec<String> = items.iter().map(|(_, p)| p.clone()).collect();
                let res = tokio::task::spawn_blocking(move || {
                    // a stopped distro stays stopped: keep the last known state until it runs again
                    let up = crate::wsl_backend::running_cached().iter().any(|r| r.eq_ignore_ascii_case(&distro));
                    if up { git::status_wsl(&distro, &paths, now()) } else { vec![None; paths.len()] }
                })
                .await
                .unwrap_or_default();
                for (i, (id, _)) in items.into_iter().enumerate() {
                    git_done(&d, id, res.get(i).cloned().flatten());
                }
                drop(permit);
            });
        }
    }
}

fn git_done(d: &Arc<Daemon>, id: String, res: Option<GitState>) {
    let mut inner = d.lock();
    inner.git_running.remove(&id);
    if let Some(mut wt) = inner.worktrees.get(&id).cloned() {
        if let Some(g) = res {
            wt.git = g;
        }
        let live = wt.live;
        d.upsert(&mut inner, wt);
        // background sweep: next check later unless activity schedules one sooner
        let next = Instant::now() + if live { GIT_SWEEP_LIVE } else { GIT_SWEEP_IDLE };
        inner.git_due.entry(id).or_insert(GitDue { due: next, first: next });
    }
}

async fn usage_loop(d: Arc<Daemon>) {
    let home = match paths::home_dir() {
        Ok(h) => h,
        Err(_) => return,
    };
    let mut last: HashMap<String, Account> = HashMap::new();
    let mut t = tokio::time::interval(USAGE_EVERY);
    loop {
        t.tick().await;
        let h = home.clone();
        let mut l = std::mem::take(&mut last);
        let res = tokio::task::spawn_blocking(move || {
            let a = usage::fetch_all(&h, &mut l, now());
            (a, l)
        })
        .await;
        let Ok((accounts, l)) = res else { continue };
        last = l;
        let mut inner = d.lock();
        if inner.accounts != accounts {
            inner.rev += 1;
            inner.accounts = accounts.clone();
            let _ = d.tx.send(Push::Accounts { rev: inner.rev, accounts });
        }
    }
}

async fn metrics_loop(d: Arc<Daemon>) {
    let ncpu = std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(1);
    let mut t = tokio::time::interval(METRICS_EVERY);
    t.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut n = 0u32;
    loop {
        tokio::select! {
            _ = t.tick() => {}
            _ = d.metrics_wake.notified() => t.reset(),
        }
        n = n.wrapping_add(1);
        if d.health.shedding() && !n.is_multiple_of(SHED_SAMPLE_EVERY) {
            continue;
        }
        let (sessions, mut sampler) = {
            let mut inner = d.lock();
            if inner.metrics_subs == 0 {
                inner.sampler = None; // stale deltas would span the idle gap
                continue;
            }
            let sessions: Vec<resources::SessionRef> = inner
                .sessions
                .values()
                .map(|s| resources::SessionRef {
                    worktree: s.wt.clone(),
                    kind: s.kind.clone(),
                    job: s.job.clone(),
                    wsl: inner.worktrees.get(&s.wt).is_some_and(|w| w.platform.is_wsl()),
                })
                .collect();
            (sessions, inner.sampler.take().unwrap_or_default())
        };
        let Ok((m, sampler)) = tokio::task::spawn_blocking(move || {
            let m = sampler.sample(&sessions, ncpu);
            (m, sampler)
        })
        .await
        else {
            continue;
        };
        let mut inner = d.lock();
        inner.sampler = Some(sampler);
        let m = Metrics { disk: inner.disk.clone(), daemon_mb: d.health.private_mb.load(Ordering::Relaxed), peers: d.peers.usage(), ..m };
        inner.rev += 1;
        inner.metrics = Some(m.clone());
        let _ = d.tx.send(Push::Metrics { rev: inner.rev, metrics: m });
    }
}

/// Recompute disk usage when it's older than DISK_EVERY and someone is watching, or on request.
async fn disk_loop(d: Arc<Daemon>) {
    let mut t = tokio::time::interval(Duration::from_secs(30));
    loop {
        let asked = tokio::select! {
            _ = t.tick() => false,
            _ = d.disk_wake.notified() => true,
        };
        let worktrees = {
            let mut inner = d.lock();
            let stale = inner.disk.as_ref().is_none_or(|x| now() - x.ts >= DISK_EVERY.as_secs() as i64);
            if !asked && !(stale && inner.metrics_subs > 0) {
                continue;
            }
            if d.health.shedding() {
                eprintln!("[{}] disk usage scan skipped: the daemon is over {} MB", now(), health::HIGH_MB);
                continue;
            }
            let mut busy = inner.disk.clone().unwrap_or_default();
            busy.busy = true;
            inner.disk = Some(busy);
            inner
                .worktrees
                .values()
                .filter(|w| w.id != DEV_ID && w.peer.is_none())
                .map(|w| (w.id.clone(), PathBuf::from(&w.path), !w.platform.is_wsl()))
                .collect::<Vec<_>>()
        };
        let dev = d.dev.clone();
        let started = Instant::now();
        let Ok(disk) = tokio::task::spawn_blocking(move || resources::scan_disk(&dev, &worktrees)).await else { continue };
        eprintln!("[{}] disk usage scanned in {:.1}s", now(), started.elapsed().as_secs_f64());
        let mut inner = d.lock();
        inner.disk = Some(disk.clone());
        if let Some(m) = inner.metrics.clone() {
            let m = Metrics { disk: Some(disk), ..m };
            inner.rev += 1;
            inner.metrics = Some(m.clone());
            let _ = d.tx.send(Push::Metrics { rev: inner.rev, metrics: m });
        }
    }
}

fn group_name(p: &Value) -> Result<String> {
    let n = p.get("name").and_then(Value::as_str).unwrap_or("").trim().to_string();
    if n.is_empty() || n.chars().count() > 60 {
        bail!("group name must be 1-60 characters");
    }
    Ok(n)
}

/// Checked against disk, not the fleet map: `agent` records the parent of a worktree it has just
/// created, before the next rescan picks it up.
fn check_parent(dev: &std::path::Path, child: &str, parent: Option<&str>) -> Result<()> {
    let there = split_peer(child).map(|(_, id)| id);
    let known = there.is_some() || paths::worktree_path(dev, child).is_dir();
    if child == DEV_ID || paths::is_delegate_id(there.as_deref().unwrap_or(child)) || !known {
        bail!("no worktree '{child}' that can be nested");
    }
    if let Some(p) = parent {
        if !paths::is_delegate_id(p) || !paths::worktree_path(dev, p).is_dir() {
            bail!("'{p}' is not a delegator (expected delegate/<slug>)");
        }
    }
    Ok(())
}

/// End every session of a worktree (hosted: kill its pty's job; `wtd run`: terminate its named job).
fn stop_sessions(d: &Daemon, id: &str) -> u64 {
    let (jobs, hosted): (Vec<String>, Vec<Arc<host::Hosted>>) = {
        let mut inner = d.lock();
        revive::stopping(&d.dev, &mut inner, id);
        d.refresh_liveness(&mut inner, id);
        let mine: Vec<&Session> = inner.sessions.values().filter(|s| s.wt == id).collect();
        (mine.iter().filter(|s| s.hosted.is_none()).map(|s| s.job.clone()).collect(), mine.iter().filter_map(|s| s.hosted.clone()).collect())
    };
    let mut n = 0;
    for h in &hosted {
        h.pty.kill();
        n += 1;
    }
    for j in &jobs {
        if !j.is_empty() && sys::terminate_job(j).unwrap_or(false) {
            n += 1;
        }
    }
    n
}

/// Run due scheduled jobs (`wtd <kind> <args…>`, output to a log next to the worktree). A job that
/// came due while the daemon was stopped runs on the next start.
/// Keep live worktrees' `github-issue-spec.md` current (issue comments, PR reviews arrive while they work).
async fn tickets_loop(d: Arc<Daemon>) {
    let mut t = tokio::time::interval(Duration::from_secs(300));
    t.tick().await;
    loop {
        t.tick().await;
        let live: Vec<String> = d.lock().worktrees.values().filter(|w| w.live && w.id != DEV_ID && w.peer.is_none() && !paths::repo_less(&w.slug)).map(|w| w.id.clone()).collect();
        if live.is_empty() || crate::settings::which("gh").is_none() {
            continue;
        }
        let dev = d.dev.clone();
        let _ = tokio::task::spawn_blocking(move || {
            for id in live {
                if let Err(e) = crate::ticket::sync(&dev, &id) {
                    eprintln!("[{}] ticket sync {id}: {e:#}", now());
                }
            }
        })
        .await;
    }
}

/// Record the day's commits while their worktrees exist, and word finished days if that is on.
async fn daylog_loop(d: Arc<Daemon>) {
    let mut t = tokio::time::interval(Duration::from_secs(600));
    t.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        t.tick().await;
        let on = d.lock().auto.switches.clone();
        if !on.daily_log {
            continue;
        }
        let dev = d.dev.clone();
        let _ = tokio::task::spawn_blocking(move || {
            crate::daylog::capture(&dev);
            if on.summaries {
                crate::daylog::summarize(&dev);
            }
        })
        .await;
    }
}

/// Watchdog: bring the tray icon back within seconds if it crashed or was killed.
async fn tray_loop() {
    let mut t = tokio::time::interval(Duration::from_secs(5));
    loop {
        t.tick().await;
        let _ = tokio::task::spawn_blocking(crate::tray::ensure).await;
    }
}

async fn jobs_loop(d: Arc<Daemon>) {
    let mut t = tokio::time::interval(Duration::from_secs(30));
    loop {
        t.tick().await;
        let due: Vec<store::Job> = {
            let mut inner = d.lock();
            let n = now();
            let (due, keep): (Vec<_>, Vec<_>) = std::mem::take(&mut inner.store.jobs).into_iter().partition(|j| j.at <= n);
            inner.store.jobs = keep;
            if !due.is_empty() {
                let _ = inner.store.save(&d.dev);
            }
            due
        };
        for j in due {
            let log_dir = if j.key.is_empty() { paths::state_dir(&d.dev) } else { PathBuf::from(&j.key).join(".claude") };
            let _ = std::fs::create_dir_all(&log_dir);
            let log = OpenOptions::new().create(true).append(true).open(log_dir.join(format!(".{}-retry.log", j.kind)));
            let (Ok(exe), Ok(log)) = (std::env::current_exe(), log) else { continue };
            eprintln!("[{}] running scheduled {} {:?}", now(), j.kind, j.args);
            let mut cmd = Command::new(exe);
            cmd.arg(&j.kind).args(&j.args).stdin(Stdio::null()).stdout(log.try_clone().map(Stdio::from).unwrap_or(Stdio::null())).stderr(Stdio::from(log));
            if let Ok(mut c) = sys::no_window(&mut cmd).spawn() {
                std::thread::spawn(move || c.wait()); // reap it
            }
        }
    }
}

/// "YYYY-MM-DD" or RFC 3339 → unix seconds.
pub fn usage_parse_date(s: &str) -> Option<i64> {
    if s.len() == 10 {
        return usage::parse_rfc3339(&format!("{s}T00:00:00Z"));
    }
    usage::parse_rfc3339(s)
}

pub fn usage_fetch_dir(dir: &std::path::Path, _last: &mut HashMap<String, Account>) -> Option<Account> {
    usage::fetch_dir(dir)
}

/// Unix seconds → local "Sun 14:05" (offset from the system clock; good enough for messages).
pub fn fmt_local(epoch: i64) -> String {
    let t = epoch + local_offset();
    let days = t.div_euclid(86400);
    let rem = t.rem_euclid(86400);
    let wd = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"][days.rem_euclid(7) as usize];
    format!("{wd} {:02}:{:02}", rem / 3600, (rem % 3600) / 60)
}

pub use crate::sys::local_offset;
pub(crate) use usage::parse_rfc3339;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parent_must_be_a_delegator_on_disk() {
        let t = std::env::temp_dir().join(format!("wtd-parent-{}", std::process::id()));
        for id in ["delegate/luop", "luop/feat/x", "plan/idea"] {
            std::fs::create_dir_all(paths::worktree_path(&t, id)).unwrap();
        }
        assert!(check_parent(&t, "luop/feat/x", Some("delegate/luop")).is_ok());
        assert!(check_parent(&t, "luop/feat/x", None).is_ok());
        assert!(check_parent(&t, "luop/feat/x", Some("plan/idea")).is_err());
        assert!(check_parent(&t, "luop/feat/x", Some("delegate/gone")).is_err());
        assert!(check_parent(&t, "luop/feat/missing", Some("delegate/luop")).is_err());
        assert!(check_parent(&t, "delegate/luop", Some("delegate/luop")).is_err());
        assert!(check_parent(&t, DEV_ID, None).is_err());
        std::fs::remove_dir_all(&t).ok();
    }

    #[test]
    fn store_parents_persist_and_default() {
        let t = std::env::temp_dir().join(format!("wtd-store-{}", std::process::id()));
        let mut s = store::Store::default();
        s.parents.insert("luop/feat/x".into(), "delegate/luop".into());
        s.save(&t).unwrap();
        assert_eq!(store::Store::load(&t).parents.get("luop/feat/x").map(String::as_str), Some("delegate/luop"));
        // a store.json written before `parents` existed still loads
        std::fs::write(paths::state_dir(&t).join("store.json"), r#"{"groups":[],"membership":{"a/b":"g1"}}"#).unwrap();
        let old = store::Store::load(&t);
        assert!(old.parents.is_empty());
        assert_eq!(old.membership.get("a/b").map(String::as_str), Some("g1"));
        std::fs::remove_dir_all(&t).ok();
    }
}
