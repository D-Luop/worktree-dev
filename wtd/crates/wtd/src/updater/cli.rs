//! `wtd update …`.

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};

use super::{apply, side_layout, installed_layout, running_version, Channel, LivePolicy, Settings};
use crate::client::Client;
use wtd_core::protocol::method;

const USAGE: &str = "usage: wtd update [--check] [--channel stable|beta] [--apply-now [--yes]]
       wtd update setup                   side by side: update connected WSL installs, then this one, without a window
       wtd update status                  what's available / staged, as JSON
       wtd update config [--auto on|off] [--channel stable|beta] [--live never|ask|auto]";

pub fn main(args: &[String]) -> Result<i32> {
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    match a.as_slice() {
        ["__apply", ver] => apply::helper_main(ver),
        ["status"] => {
            println!("{}", status()?); // one line: Settings reads the last one
            Ok(0)
        }
        ["setup"] => setup(),
        ["config", rest @ ..] => config(rest),
        ["help" | "--help" | "-h"] => {
            println!("{USAGE}");
            Ok(0)
        }
        rest => update(rest),
    }
}

/// The daemon's live view when it's running (it owns checks and downloads), else read from disk.
fn status() -> Result<Value> {
    if let Some(mut c) = Client::connect()? {
        if let Ok(v) = c.request(method::UPDATE_STATUS, json!({})) {
            return Ok(v);
        }
    }
    Ok(super::status_json("idle", None))
}

fn setup() -> Result<i32> {
    let Some(l) = side_layout() else { bail!("only a side-by-side install made by Setup updates this way") };
    let m = super::check_side(&l, Settings::load().channel)?;
    let v = m.version();
    let dev = crate::paths::dev_root()?;
    let peers = crate::peer::update::update_all(&dev, &m, &|name| println!("peer {name}"));
    if !super::is_newer(&v, running_version()) {
        println!("{}", json!({ "up_to_date": running_version(), "peers": peers }));
        return Ok(0);
    }
    let last = std::cell::Cell::new(0);
    let exe = super::fetch_setup(&l, &m, &super::fetch::Opts::default(), &|d, t| {
        let pct = if t > 0 { d * 100 / t } else { 0 };
        if pct > last.replace(pct) {
            println!("{pct}%");
        }
    })?;
    println!("installing");
    let had_daemon = Client::connect()?.is_some();
    run_setup(&exe, &dev)?;
    let new = dev.join(".wtd").join("bin").join(crate::paths::EXE);
    let is = version_of(&new);
    if is.as_deref() != Some(v.as_str()) {
        bail!("Setup ended, but {} is still {}. See {}", dev.display(), is.as_deref().unwrap_or("not answering"), l.root.join("setup.log").display());
    }
    apply::restart_side(&new, had_daemon).with_context(|| format!("{v} is installed, but restarting didn't work"))?;
    println!("{}", json!({ "updated": v, "peers": peers }));
    Ok(0)
}

const SETUP_TIMEOUT: Duration = Duration::from_secs(300);

/// Setup without its window, with this install's choices. Detached, so it finishes even if we are ended.
fn run_setup(exe: &Path, dev: &Path) -> Result<()> {
    let mut c = Command::new(exe);
    c.args(["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/MODE=side", "/PREREQS=no"]).arg(format!("/DEVROOT={}", dev.display()));
    c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    let mut child = crate::sys::spawn_detached(&mut c).with_context(|| format!("starting {}", exe.display()))?;
    let end = Instant::now() + SETUP_TIMEOUT;
    loop {
        match child.try_wait()? {
            Some(st) if st.success() => return Ok(()),
            Some(st) => bail!("Setup failed ({st}); run it yourself to see why: {}", exe.display()),
            None if Instant::now() > end => bail!("Setup is still running after {} minutes", SETUP_TIMEOUT.as_secs() / 60),
            None => std::thread::sleep(Duration::from_millis(300)),
        }
    }
}

fn version_of(exe: &Path) -> Option<String> {
    let o = crate::sys::no_window(Command::new(exe).arg("version").stdin(Stdio::null())).output().ok()?;
    let v: Value = serde_json::from_slice(&o.stdout).ok()?;
    v["version"].as_str().map(String::from)
}

fn config(args: &[&str]) -> Result<i32> {
    let mut s = Settings::load();
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        let val = it.next().copied().unwrap_or("");
        match *flag {
            "--auto" => s.auto = matches!(val, "on" | "true" | "1"),
            "--channel" => s.channel = Channel::parse(val).ok_or_else(|| anyhow::anyhow!("channel is stable or beta"))?,
            "--live" => s.live = LivePolicy::parse(val).ok_or_else(|| anyhow::anyhow!("--live is never, ask or auto"))?,
            _ => bail!("{USAGE}"),
        }
    }
    if !args.is_empty() {
        s.save()?;
        // let the daemon (and through it the tray and panel) pick the change up now
        if let Some(mut c) = Client::connect()? {
            let _ = c.request(method::UPDATE_STATUS, json!({}));
        }
    }
    println!("{}", s.to_json());
    Ok(0)
}

fn update(args: &[&str]) -> Result<i32> {
    let (mut check_only, mut apply_now, mut yes) = (false, false, false);
    let mut s = Settings::load();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match *a {
            "--check" => check_only = true,
            "--apply-now" => apply_now = true,
            "--yes" | "-y" => yes = true,
            "--channel" => {
                s.channel = it.next().and_then(|c| Channel::parse(c)).ok_or_else(|| anyhow::anyhow!("channel is stable or beta"))?;
                s.save()?;
            }
            _ => bail!("{USAGE}"),
        }
    }
    if let Some(l) = side_layout() {
        if apply_now {
            return setup();
        }
        let m = super::check_side(&l, s.channel)?;
        let newer = super::is_newer(&m.version, running_version());
        println!("{}", json!({ "current": running_version(), "latest": m.version(), "channel": s.channel.as_str(), "update_available": newer, "notes_url": m.notes_url }));
        return Ok(0);
    }
    let Some(l) = installed_layout() else {
        println!("dev build {} (a source checkout): automatic updates are off — update with git + install.sh", running_version());
        return Ok(0);
    };

    if check_only {
        let m = super::check(s.channel)?;
        let cur = l.current_version().unwrap_or_else(|| running_version().into());
        let newer = super::is_newer(&m.version, &cur);
        println!("{}", json!({ "current": cur, "latest": m.version(), "channel": s.channel.as_str(), "update_available": newer, "notes_url": m.notes_url }));
        return Ok(0);
    }

    let ready = if apply_now { l.staged() } else { None };
    let staged = if ready.is_some() { ready } else { match Client::connect()? {
        // one downloader: the daemon
        Some(mut c) => c.request(method::UPDATE_CHECK, json!({ "wait": true }))?["staged"].as_str().map(String::from),
        None => {
            eprint!("checking {} …", s.channel.as_str());
            let r = super::check_and_stage(&l, s.channel, &|d, t| if t > 0 { eprint!("\rdownloading {}%   ", d * 100 / t) });
            eprintln!();
            r?
        }
    } };
    let Some(ver) = staged else {
        println!("up to date ({})", l.current_version().unwrap_or_else(|| running_version().into()));
        return Ok(0);
    };
    if !apply_now {
        println!("{ver} is ready — it's applied when no hosted session is live, or now with `wtd update --apply-now`");
        return Ok(0);
    }
    let hosted = hosted_sessions();
    if hosted > 0 && !yes {
        bail!("{hosted} hosted session(s) are live and would end — rerun with --yes to update now");
    }
    apply::spawn_helper(&l, &ver, true)
}

pub fn hosted_sessions() -> usize {
    let Ok(Some(mut c)) = Client::connect() else { return 0 };
    c.request(method::FLEET_LIST, json!({}))
        .ok()
        .and_then(|v| v.as_array().map(|a| a.iter().filter(|w| w["hosted"].as_bool() == Some(true)).count()))
        .unwrap_or(0)
}
