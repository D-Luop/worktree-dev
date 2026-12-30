//! Commands on a peer's worktree. `app@windows/feat/x` (or `app@windows feat/x`) means the worktree
//! `app/feat/x` of the peer `windows`: the command runs on that side, by that side's own `wtd`, and a
//! terminal attaches to its session through a bridge of its own.

use std::io::{IsTerminal, Read, Write};
use std::path::Path;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};
use wtd_core::model::{peer_id, split_peer};
use wtd_core::protocol::method;

use super::Peer;
use crate::wsl_backend::path::{from_mnt, to_mnt, unc};
use crate::{agent, attach, client::Client, console, fleet, paths};

/// Creating a worktree may fetch a large repo first.
const RUN_TIMEOUT: Duration = Duration::from_secs(600);
/// `--platform peer:<name>`: a new worktree goes to that peer.
pub const PLATFORM: &str = "peer:";

/// The commands a peer may ask us to run (`cli.run`): the fleet's own, nothing that opens a window.
pub fn runnable(args: &[String]) -> bool {
    let a = |i: usize| args.get(i).map(String::as_str).unwrap_or("");
    match a(0) {
        "agent" | "archive" | "changes" | "ticket" => true,
        "account" => matches!(a(1), "ls" | "switch"),
        "repo" => a(1) == "ls",
        _ => false,
    }
}

/// Take over a command whose worktree is a peer's. `None`: it's about this side.
pub fn intercept(cmd: &str, rest: &[String]) -> Option<Result<i32>> {
    let at = |i: usize| rest.get(i).and_then(|s| split_peer(s)).map(|(p, id)| (i, p.to_string(), id));
    let verb = rest.first().map(String::as_str).unwrap_or("");
    let hit = match cmd {
        "agent" if matches!(verb, "stop" | "kill" | "hold" | "rm" | "show" | "tail" | "fresh") => (1..rest.len()).find(|i| !rest[*i].starts_with('-')).and_then(at),
        "agent" => {
            if let Some(p) = platform_peer(rest) {
                return Some(launch(&p, rest));
            }
            at(0)
        }
        "archive" | "changes" | "review" | "preflight" => at(0),
        "ticket" => at(1),
        "account" if verb == "switch" => at(1),
        _ => None,
    };
    let (i, peer, id) = hit?;
    Some((|| {
        let dev = paths::dev_root()?;
        let peer = super::find(&dev, &peer)?;
        if matches!(cmd, "review" | "preflight") {
            bail!("{cmd} runs where the worktree is: use a terminal on {}", peer.name);
        }
        let mut args = vec![cmd.to_string()];
        args.extend(rest.iter().cloned());
        args[i + 1] = id;
        match (cmd, verb) {
            ("agent", "stop" | "kill" | "hold" | "show" | "tail") => {}
            ("agent", "fresh") => {
                if fleet::caller().is_some() {
                    bail!("only the user can restart another worktree's agent");
                }
            }
            ("agent", "rm") => {
                if !rest.iter().any(|a| a == "-y" || a == "--yes") {
                    println!("About to remove {} on {}", args[2..].iter().filter(|a| !a.starts_with('-')).cloned().collect::<Vec<_>>().join("/"), peer.name);
                    if !agent::confirm("Proceed?", false) {
                        println!("aborted");
                        return Ok(1);
                    }
                    args.push("-y".into());
                }
            }
            ("agent", _) => return launch(&peer.name, &args[1..]),
            _ => {}
        }
        run_through(&dev, &peer, &args, None, false)
    })())
}

fn platform_peer(rest: &[String]) -> Option<String> {
    let v = rest.iter().position(|a| a == "--platform").and_then(|i| rest.get(i + 1).cloned()).or_else(|| rest.iter().find_map(|a| a.strip_prefix("--platform=").map(String::from)))?;
    v.strip_prefix(PLATFORM).map(String::from)
}

/// Run `wtd <args>` on the peer and pass on what it printed and its exit code.
pub fn run_through(dev: &Path, peer: &Peer, args: &[String], issue: Option<String>, watched: bool) -> Result<i32> {
    let mut w = super::reach(peer, "cli", dev).with_context(|| peer.name.clone())?;
    let r = w.request(method::CLI_RUN, json!({ "args": args, "issue": issue, "watched": watched }), RUN_TIMEOUT).map_err(|e| match e.to_string() {
        m if m.contains("unknown method") => anyhow::anyhow!("the WorkTreeDev on {} is too old for this: update it", peer.name),
        m => anyhow::anyhow!("{}: {m}", peer.name),
    })?;
    // what it says about attaching is for a terminal on its own side
    let mut out = r["stdout"].as_str().unwrap_or("").split_inclusive('\n').filter(|l| !(l.starts_with("started ") && l.contains("`wtd attach "))).collect::<String>();
    if let (Some("stop" | "kill" | "hold" | "show" | "tail" | "fresh"), Some(slug)) = (args.get(1).map(String::as_str), args.get(2)) {
        out = in_our_terms(&out, slug, args.get(3).map(String::as_str).unwrap_or(""), &peer.name);
    }
    print!("{out}");
    std::io::stdout().flush()?;
    eprint!("{}", r["stderr"].as_str().unwrap_or(""));
    Ok(r["code"].as_i64().unwrap_or(1) as i32)
}

/// Its output names the worktree as that side does, where the same words here would mean one of ours. Only
/// what heads a line and the command to reopen it are ours to change: the rest may be quoted text.
fn in_our_terms(out: &str, slug: &str, name: &str, peer: &str) -> String {
    let theirs = if slug.contains('/') { slug.to_string() } else { format!("{slug}/{name}") };
    let Some((s, n)) = theirs.split_once('/') else { return out.into() };
    let ours = peer_id(&theirs, peer);
    let line = |l: &str| match l.strip_prefix(&theirs) {
        Some(rest) if rest.trim_end().is_empty() || rest.starts_with([':', ' ']) => format!("{ours}{rest}"),
        _ if l.starts_with("stopped the session for ") => l.replacen(&theirs, &ours, 1).replacen(&format!("agent {s} {n}"), &format!("agent {s}@{peer} {n}"), 1),
        _ => l.into(),
    };
    out.split_inclusive('\n').map(line).collect()
}

/// What `wtd agent` was asked, split into what the peer runs and what stays here.
#[derive(Debug, Default, PartialEq)]
struct Launch {
    slug: String,
    name: String,
    args: Vec<String>,
    issue: Option<String>,
    /// A delegator of this side nests it here; the peer knows nothing about it.
    parent: Option<String>,
    prompt: Option<String>,
    attach: bool,
    plain: bool,
}

fn parse(rest: &[String], read: impl Fn(&str) -> Result<String>) -> Result<Launch> {
    let mut l = Launch { attach: true, plain: true, ..Default::default() };
    let mut pos = vec![];
    let mut it = rest.iter();
    while let Some(a) = it.next() {
        if !a.starts_with("--") && a != "-a" {
            pos.push(a.clone());
            continue;
        }
        let (flag, inline) = a.split_once('=').map_or((a.as_str(), None), |(f, v)| (f, Some(v.to_string())));
        let mut value = || inline.clone().or_else(|| it.next().cloned()).with_context(|| format!("{flag} needs a value"));
        if flag == "--platform" {
            value()?;
            continue;
        }
        l.plain = false;
        match flag {
            "--detach" => l.attach = false,
            "--no-claude" => {
                l.attach = false;
                l.args.push(a.clone());
            }
            "--no-auto" | "--any-account" => l.args.push(a.clone()),
            "--parent" => l.parent = Some(value()?),
            "--issue-file" => l.issue = Some(read(&value()?)?), // files are ours: send what's in them
            "--prompt-file" => l.prompt = Some(read(&value()?)?),
            "--prompt" => l.prompt = Some(value()?),
            "--from" | "--account" | "-a" | "--ticket" | "--mode" | "--project-item" => l.args.extend([flag.to_string(), value()?]),
            _ => bail!("unknown option '{a}'"),
        }
    }
    let [slug, name, refs @ ..] = pos.as_slice() else { bail!("usage: agent <slug>@<peer> <name> [options] [ref…]") };
    l.slug = split_peer(slug).map_or(slug.clone(), |(_, s)| s);
    l.name = name.clone();
    l.plain &= refs.is_empty();
    l.args.extend(refs.iter().cloned());
    Ok(l)
}

/// `wtd agent` for a peer's worktree: that side creates or reopens it, and this terminal attaches.
fn launch(peer: &str, rest: &[String]) -> Result<i32> {
    let dev = paths::dev_root()?;
    let peer = super::find(&dev, peer)?;
    let mut l = parse(rest, |f| std::fs::read_to_string(paths::normalize(f)).with_context(|| f.to_string()))?;
    let theirs = format!("{}/{}", l.slug, l.name);
    let ours = peer_id(&theirs, &peer.name);
    let caller = fleet::caller();
    let launches = !l.args.iter().any(|a| a == "--no-claude");
    l.attach &= caller.is_none() || std::io::stdin().is_terminal(); // an agent's shell can't show the session
    // the usual case, reopening a running session: nothing to set up first
    if l.plain && l.attach && std::env::var_os("WTD_DETACH").is_none() {
        match attach_to(&peer, &theirs) {
            Err(e) if e.to_string().contains("no hosted session") => {}
            r => return r,
        }
    }
    let row = Client::connect().ok().flatten().and_then(|mut c| c.request(method::FLEET_GET, json!({ "id": ours })).ok());
    let known = row.is_some();
    let live = row.is_some_and(|w| w["live"] == true);
    if let Some(p) = l.prompt.take().filter(|_| launches) {
        // as for our own: what an agent wants said in an existing session, the user approves first
        if live || (known && caller.is_some()) {
            println!("{}", fleet::send(&dev, &ours, &p)?);
        } else {
            l.args.extend(["--prompt".into(), p]);
        }
    }
    if !known {
        println!("creating {theirs} on {}…", peer.name);
    }
    let mut args = vec!["agent".to_string(), l.slug.clone(), l.name.clone()];
    args.extend(l.args.iter().cloned());
    if launches {
        args.push("--detach".into());
    }
    let code = run_through(&dev, &peer, &args, l.issue.clone(), l.attach)?;
    if code != 0 {
        return Ok(code);
    }
    if let Ok(Some(mut c)) = Client::connect() {
        let _ = c.request(method::PEER_RETRY, json!({ "name": peer.name })); // it is up now, if it wasn't
        if let Some(by) = caller.as_ref().filter(|_| launches && !live && !l.attach) {
            let _ = c.request(method::SESSION_STARTED, json!({ "id": ours, "by": by }));
        }
    }
    let started_from = agent::delegator_of(&dev, std::env::var("WTD_WORKTREE").ok().as_deref(), &std::env::current_dir()?);
    match l.parent.as_deref() {
        Some("none") => agent::record_parent(&ours, None),
        Some(p) => agent::record_parent(&ours, Some(p)),
        None if !known && l.slug != paths::DELEGATE => {
            if let Some(p) = started_from {
                agent::record_parent(&ours, Some(&p));
            }
        }
        None => {}
    }
    if !l.attach || std::env::var_os("WTD_DETACH").is_some() {
        if launches {
            println!("{ours} runs in the background on {} (open it from the roster, or `wtd attach {ours}`)", peer.name);
        }
        return Ok(0);
    }
    attach_to(&peer, &theirs)
}

fn attach_to(peer: &Peer, id: &str) -> Result<i32> {
    let (cols, rows) = console::size().unwrap_or((120, 30));
    attach::relay_to(attach::Dest::Peer(peer.clone()), method::SESSION_ATTACH, json!({ "worktree": id, "cols": cols, "rows": rows }))
}

/// `wtd attach app@windows/feat/x`, or a frontend's attach to that id.
pub fn dest(dev: &Path, id: &str) -> Result<(attach::Dest, String)> {
    Ok(match split_peer(id) {
        Some((p, theirs)) => (attach::Dest::Peer(super::find(dev, p)?), theirs),
        None => (attach::Dest::Local, id.to_string()),
    })
}

/// A bridge as a byte stream, for the binary frames of an attached session. The second value says why it
/// closed, once it has.
pub fn open(peer: &Peer) -> Result<(DuplexStream, impl FnOnce() -> String + Send)> {
    let mut run = peer.spawn().with_context(|| peer.name.clone())?;
    let (mut stdin, mut stdout) = (run.child.stdin.take().unwrap(), run.child.stdout.take().unwrap());
    let (near, far) = tokio::io::duplex(256 * 1024);
    let (mut far_r, mut far_w) = tokio::io::split(far);
    let (out_tx, mut out_rx) = tokio::sync::mpsc::channel::<Vec<u8>>(16);
    let (in_tx, mut in_rx) = tokio::sync::mpsc::channel::<Vec<u8>>(16);
    let (why_tx, why_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut b = vec![0u8; 64 * 1024];
        while let Ok(n @ 1..) = stdout.read(&mut b) {
            if out_tx.blocking_send(b[..n].to_vec()).is_err() {
                break;
            }
        }
        drop(out_tx);
        let _ = why_tx.send(run.why());
        // `run` is reaped here
    });
    std::thread::spawn(move || {
        while let Some(b) = in_rx.blocking_recv() {
            if stdin.write_all(&b).and_then(|_| stdin.flush()).is_err() {
                break;
            }
        }
    });
    tokio::spawn(async move {
        while let Some(b) = out_rx.recv().await {
            if far_w.write_all(&b).await.is_err() {
                break;
            }
        }
        let _ = far_w.shutdown().await;
    });
    tokio::spawn(async move {
        let mut b = vec![0u8; 64 * 1024];
        while let Ok(n @ 1..) = far_r.read(&mut b).await {
            if in_tx.send(b[..n].to_vec()).await.is_err() {
                break;
            }
        }
    });
    let name = peer.name.clone();
    Ok((near, move || format!("{name}: {}", why_rx.recv_timeout(Duration::from_secs(2)).unwrap_or_else(|_| "it closed the connection".into()))))
}

/// Staged image paths (ours, space-separated) as the peer's side opens them.
pub fn paths_for(peer: &Peer, staged: &[u8]) -> Vec<u8> {
    let text = String::from_utf8_lossy(staged);
    let distro = std::env::var("WSL_DISTRO_NAME").unwrap_or_default();
    let there = |p: &str| {
        let to_windows = peer.command[0].to_ascii_lowercase().ends_with(".exe");
        let q = if cfg!(windows) { to_mnt(Path::new(p)) } else if to_windows { from_mnt(p).or_else(|| (!distro.is_empty()).then(|| unc(&distro, p))).map(|p| p.to_string_lossy().into_owned()) } else { None };
        q.unwrap_or_else(|| p.to_string())
    };
    text.split(' ').map(|p| if p.is_empty() { String::new() } else { there(p) }).collect::<Vec<_>>().join(" ").into_bytes()
}

/// The daemon's end of `cli.run`: our own `wtd`, with a clean session environment.
pub fn serve_run(dev: &Path, p: &Value) -> Result<Value> {
    let mut args: Vec<String> = serde_json::from_value(p["args"].clone()).context("bad args")?;
    if !runnable(&args) {
        bail!("'{}' can't be run from another side", args.first().map(String::as_str).unwrap_or(""));
    }
    if let (Some(md), [_, slug, name, ..]) = (p["issue"].as_str(), args.as_slice()) {
        let f = paths::state_dir(dev).join("issues").join(format!("{}.md", wtd_core::model::id_to_key(&format!("{slug}/{name}"))));
        std::fs::create_dir_all(f.parent().unwrap())?;
        std::fs::write(&f, md)?;
        args.extend(["--issue-file".into(), f.to_string_lossy().into()]);
    }
    let mut c = std::process::Command::new(paths::wtd_exe());
    c.args(&args).current_dir(dev).env("WTD_DEV", dev).stdin(std::process::Stdio::null());
    for v in crate::session_env::SESSION_VARS.iter().chain(&["WTD_WORKTREE", "WTD_SESSION", "WTD_DETACH", "CODEX_HOME", "CLAUDE_CONFIG_DIR"]) {
        c.env_remove(v);
    }
    c.env_remove(agent::WATCHED);
    if p["watched"] == true {
        c.env(agent::WATCHED, "1");
    }
    if cfg!(unix) {
        c.env("TERM", "xterm-256color").env("COLORTERM", "truecolor"); // the daemon may have none; a session needs one
    }
    let o = crate::sys::no_window(&mut c).output().context("running wtd")?;
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    Ok(json!({ "code": o.status.code().unwrap_or(1), "stdout": text(&o.stdout), "stderr": text(&o.stderr) }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Vec<String> {
        s.split(' ').map(String::from).collect()
    }

    #[test]
    fn splits_what_runs_there_from_what_stays_here() {
        let read = |f: &str| Ok(format!("<{f}>"));
        let l = parse(&v("app@win feat/x --from=main --issue-file i.md --prompt-file p.md --parent delegate/app --detach api@dev"), read).unwrap();
        assert_eq!((l.slug.as_str(), l.name.as_str(), l.attach, l.plain), ("app", "feat/x", false, false));
        assert_eq!(l.args, ["--from", "main", "api@dev"]);
        assert_eq!(l.prompt.as_deref(), Some("<p.md>"));
        assert_eq!((l.issue.as_deref(), l.parent.as_deref()), (Some("<i.md>"), Some("delegate/app")));
        let l = parse(&v("app feat/x --platform peer:win"), read).unwrap();
        assert!(l.plain && l.attach && l.args.is_empty());
        assert!(parse(&v("app@win"), read).is_err());
        assert!(parse(&v("app@win x --bogus"), read).is_err());
        assert_eq!(platform_peer(&v("app x --platform=peer:win")).as_deref(), Some("win"));
        assert_eq!(platform_peer(&v("app x --platform wsl:U")), None);
    }

    #[test]
    fn output_names_the_worktree_as_we_do() {
        let say = |o: &str| in_our_terms(o, "app", "feat/x", "win");
        assert_eq!(say("app/feat/x: last 1\n  path /w/app/feat/x\n"), "app@win/feat/x: last 1\n  path /w/app/feat/x\n");
        assert_eq!(say("stopped the session for app/feat/x (kept). Reopen: agent app feat/x\n"), "stopped the session for app@win/feat/x (kept). Reopen: agent app@win feat/x\n");
        assert_eq!(in_our_terms("app/feat/xy: no\n", "app/feat/x", "", "win"), "app/feat/xy: no\n");
    }

    #[test]
    fn local_commands_are_left_alone() {
        for (c, a) in [("agent", "app feat/x api@dev"), ("agent", "stop app feat@2/x"), ("archive", "app x"), ("ask", "app@main why"), ("ticket", "show app/x"), ("agent", "ls"), ("agent", "send app@win feat/x see a@b"), ("agent", "tail app x"), ("agent", "rm --force app a@b"), ("account", "add claude me@home")] {
            assert!(intercept(c, &v(a)).is_none(), "{c} {a}");
        }
    }

    #[test]
    fn only_fleet_commands_run_for_a_peer() {
        assert!(runnable(&v("agent stop app x")) && runnable(&v("ticket show app/x")));
        for bad in ["daemon stop", "run -- sh", "host -- sh", "setup", "peer add x -- sh", "update", "hook stop", "repo rm app --delete-clone", "account rm claude x"] {
            assert!(!runnable(&v(bad)), "{bad}");
        }
        assert!(!runnable(&[]));
    }
}
