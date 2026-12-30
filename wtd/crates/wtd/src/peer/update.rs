//! Bring a side-by-side install on the other side of WSL to a release: `wtd peer update <name>`, and part of
//! `wtd update setup`, so both sides move together. The release is downloaded and checked here and installed
//! there by its own `wtd setup`, so a peer too old to know about updates can be updated too. Then its daemon
//! restarts, which resumes the sessions it hosted.

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};

use super::{cli, Peer, Wire};
use crate::updater::{self, fetch, Manifest};

/// Its setup unpacks, copies and may install a VS Code extension.
const INSTALL_TIMEOUT: Duration = Duration::from_secs(180);
const DONE: &str = "wtd-update-installed";

/// How to run something where the peer is, and its dev root there: `(["wsl.exe", "-d", "X", "--exec"], "/home/me/wtd-next")`.
/// None when it isn't a Linux side-by-side install.
fn place(p: &Peer) -> Option<(Vec<String>, String)> {
    let at = p.command.len().checked_sub(3)?;
    let dev = p.command[at].strip_suffix("/.wtd/bin/wtd").filter(|d| d.starts_with('/'))?;
    (p.command[at + 1..] == ["bridge", "--start"]).then(|| (p.command[..at].to_vec(), dev.to_string()))
}

fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

fn script(dev: &str, tar: &Path) -> String {
    let tar = quote(&tar.to_string_lossy());
    let tar = if cfg!(windows) { format!("$(wslpath -u {tar})") } else { tar };
    format!(
        r#"set -e
unset WTD_DEV WTD_PIPE WTD_PROGRAM_DIR WTD_DEV_SOURCE WTD_PEERS WTD_WORKTREE WTD_SESSION
exec 2>&1
dev={dev}
[ "$(cat "$dev/.wtd/isolated")" = next ]
tar={tar}
t="$(mktemp -d "$dev/.wtd/update.XXXXXX")"
trap 'rm -rf "$t"' EXIT
tar -xzf "$tar" -C "$t"
timeout 90 "$t/bin/wtd" setup --isolated next --dev-root "$dev" --from "$t" --yes </dev/null || true
cmp "$t/bin/wtd" "$dev/.wtd/bin/wtd"
echo {DONE}
"#,
        dev = quote(dev),
    )
}

/// wsl.exe now and then can't reach the distro ("Wsl/Service/0x8007274c") and works the next time.
const TRIES: usize = 3;

fn version_of(dev: &Path, p: &Peer) -> Result<String> {
    let ask = || Ok(Wire::open(p)?.hello("cli", dev)?["version"].as_str().unwrap_or_default().to_string());
    (1..TRIES).fold(ask(), |r: Result<String>, _| r.or_else(|_| ask()))
}

/// Install release `m` there when it is newer. The version it was on, or None if there was nothing to do.
pub fn update(dev: &Path, p: &Peer, m: &Manifest) -> Result<Option<String>> {
    let Some((prefix, there)) = place(p) else { bail!("{} isn't a side-by-side install in WSL; update it on its side", p.name) };
    let (was, new) = (version_of(dev, p)?, m.version());
    if !updater::is_newer(&new, &was) {
        return Ok(None);
    }
    let a = m.linux.as_ref().with_context(|| format!("{new} has no Linux build"))?;
    let tar = updater::Layout::installed().pending_dir(&new).join(format!("worktree-dev-{new}-linux-x64.tar.gz"));
    updater::fetch_asset(a, &tar, &fetch::Opts::default(), &|_, _| {})?;

    let mut argv = prefix;
    argv.extend(["sh", "-s"].map(String::from));
    let mut said = String::new();
    for _ in 0..TRIES {
        let mut c = Command::new(&argv[0]);
        c.args(&argv[1..]);
        said = cli::output_with(c, &script(&there, &tar), INSTALL_TIMEOUT)?;
        if !said.contains("Wsl/Service/") {
            break;
        }
    }
    if !said.lines().any(|l| l.trim() == DONE) {
        let tail: Vec<&str> = said.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
        bail!("installing {new} there failed: {}", tail[tail.len().saturating_sub(3)..].join(" · "));
    }
    let _ = std::fs::remove_file(&tar);
    cli::restart(dev, p).context("installed, but its daemon didn't restart")?;
    match version_of(dev, p)? {
        v if v == new => Ok(Some(was)),
        v => bail!("installed {new}, but its daemon answers as {v}"),
    }
}

/// Update every peer that can be; one that fails doesn't stop the others. `say` gets each name as it starts.
pub fn update_all(dev: &Path, m: &Manifest, say: &dyn Fn(&str)) -> Vec<Value> {
    let peers = super::load(dev).unwrap_or_default();
    peers
        .iter()
        .filter(|p| place(p).is_some())
        .filter_map(|p| {
            say(&p.name);
            match update(dev, p, m) {
                Ok(None) => None,
                Ok(Some(from)) => Some(json!({ "name": p.name, "ok": true, "from": from, "to": m.version() })),
                Err(e) => Some(json!({ "name": p.name, "ok": false, "error": format!("{e:#}") })),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn peer(c: &[&str]) -> Peer {
        Peer { name: "x".into(), command: c.iter().map(|s| s.to_string()).collect() }
    }

    #[test]
    fn only_a_linux_side_by_side_install_is_updated_from_here() {
        let p = place(&peer(&["wsl.exe", "-d", "Ubuntu", "--exec", "/home/me/n/.wtd/bin/wtd", "bridge", "--start"])).unwrap();
        assert_eq!(p, (["wsl.exe", "-d", "Ubuntu", "--exec"].map(String::from).to_vec(), "/home/me/n".into()));
        assert!(place(&peer(&["/mnt/c/x/.wtd/bin/wtd.exe", "bridge", "--start"])).is_none());
        assert!(place(&peer(&["ssh", "box", "wtd", "bridge", "--start"])).is_none());
        assert!(place(&peer(&["wsl.exe", "/home/me/n/.wtd/bin/wtd", "bridge"])).is_none());
        assert!(place(&peer(&["x"])).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn installs_from_the_download_and_leaves_nothing_behind() {
        use std::os::unix::fs::PermissionsExt;
        let t = updater::tests::temp("peer's dir");
        let (dev, load) = (t.join("side"), t.join("load"));
        std::fs::create_dir_all(dev.join(".wtd/bin")).unwrap();
        std::fs::create_dir_all(load.join("bin")).unwrap();
        let exe = load.join("bin/wtd");
        std::fs::write(&exe, "#!/bin/sh\ncat >/dev/null\nwhile [ $# -gt 0 ]; do case $1 in --dev-root) d=$2;; --from) f=$2;; esac; shift; done\ncp \"$f/bin/wtd\" \"$d/.wtd/bin/wtd\"\nexit 1\n").unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        let tar = t.join("a.tar.gz");
        assert!(Command::new("tar").arg("-czf").arg(&tar).arg("-C").arg(&load).arg("bin").status().unwrap().success());
        let run = || {
            let mut c = Command::new("sh");
            c.arg("-s");
            cli::output_with(c, &script(&dev.to_string_lossy(), &tar), Duration::from_secs(20)).unwrap()
        };
        assert!(!run().contains(DONE), "not a side-by-side install");
        std::fs::write(dev.join(".wtd/isolated"), "next\n").unwrap();
        assert!(run().contains(DONE));
        let mut left: Vec<_> = std::fs::read_dir(dev.join(".wtd")).unwrap().flatten().map(|e| e.file_name().into_string().unwrap()).collect();
        left.sort();
        assert_eq!(left, ["bin", "isolated"]);
        std::fs::remove_dir_all(&t).ok();
    }
}
