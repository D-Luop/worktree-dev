//! `wtd bridge [--start]`: this side's daemon on stdin and stdout, byte for byte. Another daemon (or its
//! terminal client) runs it to reach us, through WSL interop, `wsl.exe` or anything else that carries
//! stdio. Nothing but the daemon's own bytes may ever go to stdout.

use std::io::{Read, Write};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::{daemon, ipc, paths};

pub fn main(args: &[String]) -> Result<i32> {
    if let Some(a) = args.iter().find(|a| *a != "--start") {
        bail!("unknown argument '{a}' (usage: wtd bridge [--start])");
    }
    if ipc::connect_blocking().context("connecting to the daemon")?.is_none() {
        if args.is_empty() {
            bail!("the WorkTreeDev daemon isn't running there");
        }
        if daemon::stopped_by_user(&paths::dev_root()?) {
            bail!("the WorkTreeDev daemon was stopped there; start it again on that side");
        }
        use_login_path();
        daemon::launch()?;
    }
    tokio::runtime::Builder::new_current_thread().enable_all().build()?.block_on(relay())?;
    Ok(0)
}

async fn relay() -> Result<()> {
    let (mut from, mut to) = tokio::io::split(ipc::connect().await.context("connecting to the daemon")?);
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Vec<u8>>(16);
    std::thread::spawn(move || {
        let (mut stdin, mut b) = (std::io::stdin().lock(), vec![0u8; 64 * 1024]);
        while let Ok(n @ 1..) = stdin.read(&mut b) {
            if tx.blocking_send(b[..n].to_vec()).is_err() {
                return;
            }
        }
    });
    let mut up = tokio::spawn(async move {
        while let Some(b) = rx.recv().await {
            if to.write_all(&b).await.is_err() {
                return;
            }
        }
        let _ = to.shutdown().await;
    });
    let down = async {
        let mut b = vec![0u8; 64 * 1024];
        let mut out = std::io::stdout().lock();
        while let Ok(n @ 1..) = from.read(&mut b).await {
            if out.write_all(&b[..n]).and_then(|_| out.flush()).is_err() {
                return;
            }
        }
    };
    tokio::pin!(down);
    tokio::select! {
        _ = &mut down => {}
        // the caller is done: a moment for an answer still on its way (a named pipe can't be half-closed)
        _ = &mut up => { let _ = tokio::time::timeout(Duration::from_millis(500), down).await; }
    }
    Ok(())
}

/// `wsl.exe --exec` starts us without a login shell, so without the PATH that has `claude`, `node` and
/// friends on it. Sessions started for a peer get the daemon's PATH, so ask the user's shell for theirs.
#[cfg(unix)]
fn use_login_path() {
    let shell = std::env::var("SHELL").ok().filter(|s| s.starts_with('/')).unwrap_or_else(|| "/bin/sh".into());
    let mut c = std::process::Command::new(shell);
    c.args(["-ilc", "printf '\\nWTD_PATH=%s\\n' \"$PATH\""]);
    let found = crate::peer::cli::output_with(c, "", Duration::from_secs(5)).ok().and_then(|o| login_path(&o));
    let own = std::env::var("PATH").unwrap_or_default();
    let mut dirs: Vec<std::path::PathBuf> = found.as_deref().map(|p| std::env::split_paths(p).collect()).unwrap_or_default();
    dirs.extend(paths::home_dir().ok().map(|h| h.join(".local").join("bin")));
    dirs.extend(std::env::split_paths(&own));
    let mut seen = std::collections::HashSet::new();
    dirs.retain(|d| !d.as_os_str().is_empty() && seen.insert(d.clone()));
    if let Ok(p) = std::env::join_paths(dirs) {
        std::env::set_var("PATH", p);
    }
}
#[cfg(windows)]
fn use_login_path() {}

#[cfg_attr(windows, allow(dead_code))]
fn login_path(out: &str) -> Option<String> {
    out.lines().rev().find_map(|l| l.strip_prefix("WTD_PATH=")).filter(|p| p.contains('/')).map(String::from)
}

#[cfg(test)]
mod tests {
    #[test]
    fn login_path_survives_a_chatty_profile() {
        assert_eq!(super::login_path("Welcome!\nWTD_PATH=/a:/b\nbye\n").as_deref(), Some("/a:/b"));
        assert_eq!(super::login_path("Welcome!\n"), None);
        assert_eq!(super::login_path("WTD_PATH=\n"), None);
    }
}
