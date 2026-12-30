//! The installs in WSL that follow this one: starting, stopping or restarting the daemon here does the same
//! there, so from Windows it is one thing with a WSL part (`wtd peer on|off`). Only a peer reached with
//! `wsl.exe … bridge --start` follows; stopping a daemon in WSL never touches the Windows one.
//!
//! Starting needs nothing here: the new daemon's link starts theirs. While ours is stopped by the user, no
//! command of ours starts theirs either (see `Peer::command`).

use std::path::Path;

use anyhow::Result;
use serde_json::json;
use wtd_core::protocol::method;

use super::{cli, Peer};

pub fn followers(dev: &Path) -> Vec<Peer> {
    super::load(dev).unwrap_or_default().into_iter().filter(|p| p.wsl_distro().is_some() && p.starts()).collect()
}

/// Each on its own thread; what went wrong, by name.
fn each(peers: Vec<Peer>, f: impl Fn(&Peer) -> Result<()> + Send + Sync) -> Vec<String> {
    std::thread::scope(|s| {
        let all: Vec<_> = peers.iter().map(|p| (p, s.spawn(|| f(p)))).collect();
        all.into_iter().filter_map(|(p, h)| h.join().unwrap_or(Ok(())).err().map(|e| format!("{}: {e:#}", p.name))).collect()
    })
}

pub fn stop(dev: &Path) -> Vec<String> {
    each(followers(dev), |p| stop_one(dev, p))
}

pub fn restart(dev: &Path) -> Vec<String> {
    each(followers(dev).into_iter().filter(|p| p.asleep().is_none()).collect(), |p| cli::restart(dev, p))
}

/// Without waking anything: a distro that is off, or a daemon that isn't running, is stopped already.
pub fn stop_one(dev: &Path, p: &Peer) -> Result<()> {
    if p.asleep().is_some() {
        return Ok(());
    }
    let quiet = Peer { command: p.command.iter().filter(|a| *a != "--start").cloned().collect(), ..p.clone() };
    let mut w = match super::reach(&quiet, "cli", dev) {
        Err(e) if format!("{e:#}").contains("daemon isn't running") => return Ok(()),
        r => r?,
    };
    w.request(method::SHUTDOWN, json!({ "force": true, "restart": false }), super::HELLO_TIMEOUT)?;
    Ok(())
}
