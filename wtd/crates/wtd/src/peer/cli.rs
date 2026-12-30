//! `wtd peer ls | detect | add <name> [-- command…] | rm <name> | test <name> | retry [<name>] |
//! on <distro> | off <name> | restart <name> | update <name> | accounts <name> | run <name> -- <wtd command…>`. A table for a person, JSON otherwise (the Settings page).

use std::io::{IsTerminal, Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use serde::Serialize;
use serde_json::{json, Value};
use wtd_core::protocol::method;

use super::{valid_name, Peer, Wire};
use crate::client::Client;
use crate::settings::{load_config, out, update_config};
use crate::{paths, platforms, sys};

const USAGE: &str = "usage: wtd peer ls | detect | add <name> [-- <command…>] | rm <name> | test <name> | retry [<name>] | on <distro> | off <name> | restart <name> | update <name> | accounts <name> | run <name> -- <wtd command…>";
/// Finding installs may boot a distro.
const LOOK_TIMEOUT: Duration = Duration::from_secs(30);

pub fn main(args: &[String]) -> Result<i32> {
    let dev = paths::dev_root()?;
    let human = std::io::stdout().is_terminal() && !args.iter().any(|a| a == "--json");
    let a: Vec<&str> = args.iter().map(String::as_str).take_while(|a| *a != "--").filter(|a| *a != "--json").collect();
    let command: Vec<String> = args.iter().skip_while(|a| *a != "--").skip(1).cloned().collect();
    match a.as_slice() {
        [] | ["ls"] => list(&dev, human),
        ["detect"] => {
            let found = detect(&dev);
            if !human {
                return out(json!(found));
            }
            if found.is_empty() {
                println!("no WorkTreeDev found on the other side. If it is installed, name it: wtd peer add <name> -- <path to wtd> bridge --start");
            }
            for f in found {
                println!("{:<16} {}{}", f.name, f.command.join(" "), if f.added { "   (added)" } else { "" });
            }
            Ok(0)
        }
        ["add", name] => add(&dev, name, command, human),
        ["rm", name] => {
            if !super::load(&dev)?.iter().any(|p| p.name == *name) {
                bail!("no peer '{name}'");
            }
            edit(&dev, |l| l.retain(|p| p["name"] != *name))?;
            retry(None);
            if human { println!("removed {name}; nothing on its side changed"); Ok(0) } else { out(json!({ "removed": name })) }
        }
        ["on", distro] => {
            let (name, command, installed) = turn_on(&dev, distro)?;
            if super::load(&dev)?.iter().any(|p| p.name == name) {
                retry(Some(&name));
                if human { println!("{name} is already on"); return Ok(0) }
                return out(json!({ "name": name, "ok": true }));
            }
            if installed {
                println!("installed in {distro}"); // Settings reads the last line
            }
            add(&dev, &name, command, human)
        }
        ["off", name] => {
            let p = super::find(&dev, name)?;
            // first forget it, or the daemon here would start it again
            edit(&dev, |l| l.retain(|p| p["name"] != *name))?;
            retry(None);
            std::thread::sleep(Duration::from_millis(500));
            super::both::stop_one(&dev, &p).with_context(|| format!("{name} is off here, but its daemon didn't stop"))?;
            if human { println!("{name} is off; its files and worktrees are still there"); Ok(0) } else { out(json!({ "off": name })) }
        }
        ["test", name] => {
            let r = test(&dev, &super::find(&dev, name)?);
            match (&r, human) {
                (Ok(v), true) => println!("{name} answers in {} ms: version {}, {} worktree(s), dev root {}", v["ms"], v["version"].as_str().unwrap_or("?"), v["worktrees"], v["dev_root"].as_str().unwrap_or("?")),
                (Ok(v), false) => return out(v.clone()),
                (Err(e), _) => bail!("{name}: {e:#}"),
            }
            Ok(0)
        }
        ["retry"] => { retry(None); Ok(0) }
        ["retry", name] => { retry(Some(name)); Ok(0) }
        // its logins and their limits; a client of its own, since a peer link isn't sent them
        ["accounts", name] => {
            let mut w = Wire::open(&super::find(&dev, name)?)?;
            w.hello("cli", &dev)?;
            out(json!(w.snapshot(LOOK_TIMEOUT)?.accounts))
        }
        ["restart", name] => {
            restart(&dev, &super::find(&dev, name)?)?;
            println!("restarted the daemon on {name}");
            Ok(0)
        }
        // to the newest release on this install's channel; `wtd update setup` does it along with this side
        ["update", name] => {
            let m = crate::updater::check(crate::updater::Settings::load().channel)?;
            let was = super::update::update(&dev, &super::find(&dev, name)?, &m)?;
            if !human {
                return out(json!({ "name": name, "version": m.version(), "from": was }));
            }
            match was {
                Some(v) => println!("updated {name} from {v} to {}", m.version()),
                None => println!("{name} is up to date"),
            }
            Ok(0)
        }
        ["run", name] if !command.is_empty() => super::remote::run_through(&dev, &super::find(&dev, name)?, &command, None, false),
        _ => bail!("{USAGE}"),
    }
}

/// Its own `daemon restart`, run from here, would miss the login PATH its sessions need. So end it the way
/// a restart does, and have the bridge start it again, which resumes the sessions it hosted.
pub(super) fn restart(dev: &Path, peer: &Peer) -> Result<()> {
    super::may_start();
    if !peer.starts() {
        bail!("{} can't be started from here (its command doesn't end in `bridge --start`); restart it on its side", peer.name);
    }
    let pid = |h: &Value| h["pid"].as_u64();
    let mut w = Wire::open(peer)?;
    let was = pid(&w.hello("cli", dev)?);
    w.request(method::SHUTDOWN, json!({ "force": true, "restart": true }), LOOK_TIMEOUT)?;
    drop(w);
    let end = Instant::now() + LOOK_TIMEOUT;
    loop {
        std::thread::sleep(Duration::from_millis(500)); // it goes 200 ms after answering
        let r = Wire::open(peer).and_then(|mut w| w.hello("cli", dev));
        match r {
            Ok(h) if was.is_none() || pid(&h) != was => break,
            Err(e) if Instant::now() > end => return Err(e.context("it stopped but didn't come back")),
            Ok(_) if Instant::now() > end => bail!("it didn't stop"),
            _ => {}
        }
    }
    retry(Some(&peer.name));
    Ok(())
}

fn list(dev: &Path, human: bool) -> Result<i32> {
    let v = match Client::connect()? {
        Some(mut c) => c.request(method::PEER_LIST, json!({}))?,
        None => json!(super::load(dev)?.iter().map(|p| json!({ "name": p.name, "state": "offline", "detail": "the daemon here isn't running", "command": p.command })).collect::<Vec<_>>()),
    };
    if !human {
        return out(v);
    }
    let rows = v.as_array().cloned().unwrap_or_default();
    if rows.is_empty() {
        println!("no peers. `wtd peer detect` looks for a WorkTreeDev on the other side of WSL");
    }
    for p in rows {
        let s = |k: &str| p[k].as_str().unwrap_or("").to_string();
        let n = if s("state") == "connected" { format!("{} worktree(s)", p["worktrees"]) } else { String::new() };
        println!("{:<16} {:<11} {:<10} {}", s("name"), s("state"), s("platform"), [n, s("detail")].iter().filter(|x| !x.is_empty()).cloned().collect::<Vec<_>>().join(" · "));
    }
    Ok(0)
}

fn add(dev: &Path, name: &str, command: Vec<String>, human: bool) -> Result<i32> {
    if !valid_name(name) {
        bail!("'{name}': a peer's name is lowercase letters, digits and -");
    }
    if super::load(dev)?.iter().any(|p| p.name == name) {
        bail!("there is already a peer '{name}' (remove it first: wtd peer rm {name})");
    }
    let command = if command.is_empty() {
        let found = detect(dev);
        found.iter().find(|f| f.name == name).map(|f| f.command.clone()).with_context(|| match found.len() {
            0 => format!("no WorkTreeDev found on the other side; give its command: wtd peer add {name} -- <path to wtd> bridge --start"),
            _ => format!("'{name}' wasn't found; there is: {}", found.iter().map(|f| f.name.as_str()).collect::<Vec<_>>().join(", ")),
        })?
    } else {
        command
    };
    edit(dev, |l| l.push(json!({ "name": name, "command": command })))?;
    let tested = test(dev, &Peer { name: name.into(), command: command.clone() });
    retry(None);
    if !human {
        return out(json!({ "name": name, "command": command, "ok": tested.is_ok(), "error": tested.err().map(|e| format!("{e:#}")) }));
    }
    match tested {
        Ok(v) => println!("added {name}: it answers, with {} worktree(s)", v["worktrees"]),
        Err(e) => println!("added {name}, but it doesn't answer yet: {e:#}"),
    }
    Ok(0)
}

fn edit(dev: &Path, f: impl FnOnce(&mut Vec<Value>)) -> Result<()> {
    if std::env::var_os("WTD_PEERS").is_some_and(|v| !v.is_empty()) {
        bail!("peers come from WTD_PEERS here, so the setting isn't used");
    }
    super::load(dev)?; // don't write over a config that is broken right now
    let mut list = load_config(dev)["peers"].as_array().cloned().unwrap_or_default();
    f(&mut list);
    update_config(dev, |c| {
        c["peers"] = json!(list);
        if list.is_empty() {
            c.as_object_mut().map(|o| o.shift_remove("peers"));
        }
    })
}

/// Have the daemon pick the change up now (it would within seconds anyway).
fn retry(name: Option<&str>) {
    if let Ok(Some(mut c)) = Client::connect() {
        let _ = c.request(method::PEER_RETRY, json!({ "name": name }));
    }
}

pub fn test(dev: &Path, p: &Peer) -> Result<Value> {
    let t = Instant::now();
    let mut w = Wire::open(p)?;
    let h = w.hello("cli", dev)?;
    let ms = t.elapsed().as_millis() as u64;
    if h["instance"].as_str() == Some(super::instance(dev).as_str()) {
        bail!("that command reaches this same install, not another one");
    }
    let l = w.request(method::FLEET_LIST, json!({}), Duration::from_secs(20))?;
    let own = l.as_array().into_iter().flatten().filter(|w| w["peer"].is_null() && w["id"] != wtd_core::model::DEV_ID).count();
    Ok(json!({ "ok": true, "ms": ms, "version": h["version"], "platform": h["platform"], "dev_root": h["dev_root"], "worktrees": own }))
}

// --- finding the other side ---------------------------------------------------------------------------

#[derive(Debug, Serialize, PartialEq)]
pub struct Found {
    pub name: String,
    pub command: Vec<String>,
    /// Already a peer.
    pub added: bool,
}

/// WorkTreeDev installs across the WSL border: the Windows ones from a distro, every distro's from
/// Windows. Only looks; adding one is the user's call.
pub fn detect(dev: &Path) -> Vec<Found> {
    let have = super::load(dev).unwrap_or_default();
    let mut found: Vec<Found> = vec![];
    let commands: Vec<(String, Vec<String>)> = if cfg!(windows) {
        platforms::list_distros().iter().flat_map(|d| in_distro(d)).collect()
    } else if std::env::var_os("WSL_DISTRO_NAME").is_some() || Path::new("/run/WSL").exists() {
        on_windows(Path::new("/mnt/c/Users"))
    } else {
        vec![]
    };
    for (name, command) in commands {
        if found.iter().any(|f| f.command == command) {
            continue;
        }
        let mut unique = name.clone();
        for n in 2.. {
            if !found.iter().any(|f| f.name == unique) {
                break;
            }
            unique = format!("{name}-{n}");
        }
        let added = have.iter().find(|p| p.command == command).map(|p| p.name.clone());
        found.push(Found { added: added.is_some(), name: added.unwrap_or(unique), command });
    }
    found
}

fn peer_name(base: &str, isolated: &str) -> String {
    let n: String = [base, isolated].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join("-").to_lowercase()
        .chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    n.trim_matches('-').chars().take(32).collect()
}

/// Each Windows user's installed program, or the checkout their dev-root pin names, through /mnt.
fn on_windows(users: &Path) -> Vec<(String, Vec<String>)> {
    let mut out = vec![];
    for u in std::fs::read_dir(users).into_iter().flatten().flatten().map(|e| e.path()) {
        let pin = |f: &str| {
            let t = std::fs::read_to_string(u.join(".config").join("wtd").join(f)).ok()?;
            crate::wsl_backend::path::to_mnt(Path::new(t.trim())).map(std::path::PathBuf::from)
        };
        let dirs = [
            pin("program-dir").map(|d| d.join("current")),
            Some(u.join("AppData").join("Local").join("WorkTreeDev").join("current")),
            pin("dev-root").map(|d| d.join(".wtd")),
        ];
        for d in dirs.into_iter().flatten() {
            let exe = d.join("bin").join("wtd.exe");
            if exe.is_file() {
                let iso = std::fs::read_to_string(d.join("isolated")).unwrap_or_default();
                out.push((peer_name("windows", iso.trim()), vec![exe.to_string_lossy().into(), "bridge".into(), "--start".into()]));
            }
        }
    }
    out
}

/// Prints `<wtd>\t<isolated name>` for every native install in the user's home.
const LOOK_SH: &str = r#"for d in "$HOME/.local/share/worktree-dev/current" "$(cat "$HOME/.config/wtd/dev-root" 2>/dev/null)/.wtd" "$HOME"/*/.wtd "$HOME"/*/*/.wtd; do
  [ -x "$d/bin/wtd" ] && printf '%s\t%s\n' "$d/bin/wtd" "$(cat "$d/isolated" 2>/dev/null)"
done
echo wtd-looked
exit 0
"#;
const LOOKED: &str = "wtd-looked";

fn in_distro(distro: &str) -> Vec<(String, Vec<String>)> {
    look(distro).unwrap_or_default()
}

/// An error when the distro couldn't be asked, which isn't the same as having none.
fn look(distro: &str) -> Result<Vec<(String, Vec<String>)>> {
    let mut said = String::new();
    for _ in 0..2 {
        let mut c = Command::new("wsl.exe");
        // the script goes in on stdin, so wsl.exe's own quoting rules never see it
        c.args(["-d", distro, "--exec", "sh", "-s"]);
        said = output_with(c, LOOK_SH, LOOK_TIMEOUT).unwrap_or_else(|e| format!("{e:#}"));
        if said.lines().any(|l| l.trim() == LOOKED) {
            return Ok(parse_look(distro, &said));
        }
    }
    bail!("{distro} didn't answer: {}", said.split_whitespace().collect::<Vec<_>>().join(" "))
}

/// The install in `distro` that is this one's WSL part: one we have, one that is there (side by side like
/// ours, if there is a choice), or a new one. → its name, command, and whether it was installed now
fn turn_on(dev: &Path, distro: &str) -> Result<(String, Vec<String>, bool)> {
    let have = super::load(dev)?;
    if let Some(p) = have.iter().find(|p| p.wsl_distro().is_some_and(|d| d.eq_ignore_ascii_case(distro))) {
        return Ok((p.name.clone(), p.command.clone(), false));
    }
    let pick = |mut l: Vec<(String, Vec<String>)>| {
        let like_ours = peer_name(distro, &crate::isolated::name(dev).unwrap_or_default());
        l.sort_by_key(|(n, _)| *n != like_ours);
        l.into_iter().next()
    };
    let (found, installed) = match pick(look(distro)?) {
        Some(f) => (f, false),
        None => {
            super::update::install(distro)?;
            (pick(look(distro)?).context("installed, but it can't be found there")?, true)
        }
    };
    let mut name = found.0.clone();
    for n in 2.. {
        if !have.iter().any(|p| p.name == name) {
            break;
        }
        name = format!("{}-{n}", found.0);
    }
    Ok((name, found.1, installed))
}

fn parse_look(distro: &str, text: &str) -> Vec<(String, Vec<String>)> {
    text.lines()
        .filter_map(|l| l.split_once('\t'))
        .filter(|(exe, _)| exe.starts_with('/'))
        .map(|(exe, iso)| (peer_name(distro, iso.trim()), ["wsl.exe", "-d", distro, "--exec", exe, "bridge", "--start"].map(String::from).to_vec()))
        .collect()
}

/// Run `c` with `input` on stdin; its stdout. Ended after `timeout`.
pub(super) fn output_with(mut c: Command, input: &str, timeout: Duration) -> Result<String> {
    #[cfg(unix)]
    unsafe {
        use std::os::unix::process::CommandExt;
        // its own session: an interactive shell must not take over this terminal
        c.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    let mut child = sys::no_window(&mut c).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
    let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
    let mut so = child.stdout.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut b = vec![];
        let _ = so.read_to_end(&mut b);
        let _ = tx.send(b);
    });
    let got = rx.recv_timeout(timeout);
    #[cfg(unix)]
    unsafe {
        libc::kill(-(child.id() as i32), libc::SIGKILL);
    }
    let _ = child.kill();
    let _ = child.wait();
    Ok(platforms::decode_wsl_output(&got.context("no answer in time")?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_from_where_an_install_is() {
        assert_eq!(peer_name("windows", ""), "windows");
        assert_eq!(peer_name("Ubuntu-24.04", "next"), "ubuntu-24-04-next");
        assert!(valid_name(&peer_name("Some Very Long Distro Name With_Odd.Chars", "isolated")));
    }

    #[test]
    fn finds_windows_installs_through_mnt() {
        let t = std::env::temp_dir().join(format!("wtd-look-{}", std::process::id()));
        let bin = t.join("ann/AppData/Local/WorkTreeDev/current/bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(t.join("bob/.config/wtd")).unwrap();
        std::fs::write(t.join("bob/.config/wtd/dev-root"), "Z:\\nowhere\r\n").unwrap();
        std::fs::write(bin.join("wtd.exe"), "").unwrap();
        let f = on_windows(&t);
        assert_eq!(f.len(), 1);
        assert_eq!((f[0].0.as_str(), &f[0].1[1..]), ("windows", &["bridge".to_string(), "--start".into()][..]));
        std::fs::remove_dir_all(&t).ok();
    }

    #[test]
    fn distro_installs_become_wsl_commands() {
        let f = parse_look("Ubuntu", "motd line\n/home/u/.local/share/worktree-dev/current/bin/wtd\t\n/home/u/n/.wtd/bin/wtd\tnext\n");
        assert_eq!(f[0], ("ubuntu".into(), ["wsl.exe", "-d", "Ubuntu", "--exec", "/home/u/.local/share/worktree-dev/current/bin/wtd", "bridge", "--start"].map(String::from).to_vec()));
        assert_eq!(f[1].0, "ubuntu-next");
    }

    #[cfg(unix)]
    #[test]
    fn the_look_script_finds_regular_and_isolated_installs() {
        use std::os::unix::fs::PermissionsExt;
        let t = std::env::temp_dir().join(format!("wtd-looksh-{}", std::process::id()));
        for d in [".local/share/worktree-dev/current/bin", "side/.wtd/bin", "old/.wtd/bin"] {
            std::fs::create_dir_all(t.join(d)).unwrap();
        }
        for f in [".local/share/worktree-dev/current/bin/wtd", "side/.wtd/bin/wtd"] {
            std::fs::write(t.join(f), "").unwrap();
            std::fs::set_permissions(t.join(f), std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::fs::write(t.join("side/.wtd/isolated"), "next\n").unwrap();
        let mut c = Command::new("sh");
        c.arg("-s").env("HOME", &t);
        let names: Vec<String> = parse_look("Deb", &output_with(c, LOOK_SH, LOOK_TIMEOUT).unwrap()).into_iter().map(|f| f.0).collect();
        assert_eq!(names, ["deb", "deb-next"]);
        std::fs::remove_dir_all(&t).ok();
    }
}
