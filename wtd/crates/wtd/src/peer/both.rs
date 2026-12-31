//! The installs in WSL that follow this one: starting, stopping or restarting the daemon here does the same
//! there, so from Windows it is one thing with a WSL part (`wtd peer on|off`). Only a peer reached with
//! `wsl.exe … bridge --start` follows; stopping a daemon in WSL never touches the Windows one.
//!
//! Starting needs nothing here: the new daemon's link starts theirs. While ours is stopped by the user, no
//! command of ours starts theirs either (see `Peer::command`).

use std::path::Path;
use std::time::{Duration, Instant};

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

/// WSL can be out of reach for minutes; a daemon there must not outlive ours for that.
const KEEP_TRYING: Duration = Duration::from_secs(180);

/// Tries again until it is stopped, or ours was started again meanwhile.
pub fn stop(dev: &Path) -> Vec<String> {
    each(followers(dev), |p| until(KEEP_TRYING, Duration::from_secs(3), || !crate::daemon::stopped_by_user(dev), || stop_one(dev, p)))
}

fn until(limit: Duration, pause: Duration, dropped: impl Fn() -> bool, mut f: impl FnMut() -> Result<()>) -> Result<()> {
    let end = Instant::now() + limit;
    loop {
        match f() {
            Err(e) if Instant::now() >= end => return Err(e),
            Err(_) if dropped() => return Ok(()),
            Err(_) => std::thread::sleep(pause),
            ok => return ok,
        }
    }
}

pub fn restart(dev: &Path) -> Vec<String> {
    each(followers(dev).into_iter().filter(|p| !off(p)).collect(), |p| cli::restart(dev, p))
}

/// Its distro is known to be shut down. When WSL doesn't say, it may well be up.
fn off(p: &Peer) -> bool {
    cfg!(windows) && p.wsl_distro().is_some_and(|d| crate::wsl_backend::is_running(d) == Some(false))
}

/// Without waking anything: a distro that is off, or a daemon that isn't running, is stopped already.
/// Done only once the daemon there is seen gone.
pub fn stop_one(dev: &Path, p: &Peer) -> Result<()> {
    if off(p) {
        return Ok(());
    }
    let quiet = Peer { command: p.command.iter().filter(|a| *a != "--start").cloned().collect(), ..p.clone() };
    let up = || match super::reach(&quiet, "cli", dev) {
        Err(e) if format!("{e:#}").contains("daemon isn't running") => Ok(None),
        r => r.map(Some),
    };
    let Some(mut w) = up()? else { return Ok(()) };
    w.request(method::SHUTDOWN, json!({ "force": true, "restart": false }), super::HELLO_TIMEOUT)?;
    drop(w);
    for _ in 0..20 {
        std::thread::sleep(Duration::from_millis(500)); // it goes 200 ms after answering
        if up()?.is_none() {
            return Ok(());
        }
    }
    anyhow::bail!("it was told to stop, but still runs")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stop_is_tried_again_until_it_works() {
        let run = |limit, dropped: bool, good_at: u32| {
            let mut n = 0;
            let r = until(Duration::from_millis(limit), Duration::from_millis(1), || dropped, || {
                n += 1;
                if n >= good_at { Ok(()) } else { anyhow::bail!("no answer within 30s") }
            });
            (r.is_ok(), n)
        };
        assert_eq!(run(5000, false, 4), (true, 4));
        assert_eq!(run(0, false, 4), (false, 1), "out of time: it says so");
        assert_eq!(run(5000, true, 4), (true, 1), "ours was started again: theirs may run");
    }
}
