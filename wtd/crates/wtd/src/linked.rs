//! Linked installs: another worktree-dev dev root whose worktrees this one shows and opens **in
//! place** (`config.json` → `linked: ["/home/me/dev"]`). Nothing is copied or moved: Claude keeps a
//! conversation under the folder it ran in, so a worktree has to stay where it is to keep its history.
//! The conversation id and account are read from, and written back to, the files the other install keeps
//! in the worktree (`.claude-session`, `.claude-account`), so a session can be continued from either.
//!
//!   wtd migrate scan            → { linked: […], found: [{ path, active, archived, repos }] }
//!   wtd migrate link <dir>      link it, and take over its repos folder, boards and base branches
//!   wtd migrate unlink <dir>    forget it (its files are untouched)

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};

use crate::{gitx, paths, settings, wt};

const SESSION: &str = ".claude-session";
const ACCOUNT: &str = ".claude-account";
const CODEX_ACCOUNT: &str = ".codex-account";
const CODEX_SESSION: &str = ".codex-session";
/// An archived worktree reduced to its notes plus this manifest; its commits are pinned in the clone.
const STUB: &str = ".wtd-archive";

pub fn roots(dev: &Path) -> Vec<PathBuf> {
    settings::load_config(dev).get("linked").and_then(Value::as_array).into_iter().flatten()
        .filter_map(Value::as_str).map(paths::normalize).filter(|p| p.join("worktrees").is_dir()).collect()
}

fn under(root: &Path, id: &str) -> PathBuf {
    id.split('/').fold(root.join("worktrees"), |p, c| p.join(c))
}

/// The dev root whose `worktrees/` holds (or would hold) this worktree.
pub fn home_of(dev: &Path, id: &str) -> PathBuf {
    if under(dev, id).exists() {
        return dev.to_path_buf();
    }
    roots(dev).into_iter().find(|r| under(r, id).exists()).unwrap_or_else(|| dev.to_path_buf())
}

pub fn is_linked(dev: &Path, id: &str) -> bool {
    home_of(dev, id) != dev
}

fn archive_dir(root: &Path, slug: &str, name: &str) -> PathBuf {
    name.split('/').fold(root.join("worktrees").join(slug).join("archive"), |p, c| p.join(c))
}

/// Where `slug/name` is archived, here or in a linked install: `(its dev root, the folder)`.
pub fn archived(dev: &Path, slug: &str, name: &str) -> Option<(PathBuf, PathBuf)> {
    std::iter::once(dev.to_path_buf()).chain(roots(dev)).map(|r| { let a = archive_dir(&r, slug, name); (r, a) })
        .find(|(_, a)| a.join(".git").exists() || a.join(STUB).is_file())
}

/// `<dev>/.wtd/<rel>`, or a linked install's when this one has none (env files, review notes).
pub fn local(dev: &Path, rel: &str) -> PathBuf {
    let own = dev.join(".wtd").join(rel);
    if own.exists() {
        return own;
    }
    roots(dev).into_iter().map(|r| r.join(".wtd").join(rel)).find(|p| p.exists()).unwrap_or(own)
}

// --- conversation and account ------------------------------------------------------------------------

fn read(p: PathBuf) -> Option<String> {
    std::fs::read_to_string(p).ok().map(|s| s.trim().to_string())
}

/// A linked worktree's own files → our session state. Call before resuming.
pub fn import(dev: &Path, wtp: &Path, key: &str) -> Result<()> {
    if let Some(id) = read(wtp.join(SESSION)).filter(|s| !s.is_empty()) {
        wt::write_state(dev, "session-ids", key, &id)?;
    }
    // a Codex worktree: whichever account file was written last says which tool it uses
    let at = |f: &str| std::fs::metadata(wtp.join(f)).and_then(|m| m.modified()).ok();
    if at(CODEX_ACCOUNT).is_some() && at(CODEX_ACCOUNT) > at(ACCOUNT) {
        let a = read(wtp.join(CODEX_ACCOUNT)).unwrap_or_default();
        let name = Path::new(&a).file_name().map(|n| n.to_string_lossy().to_string()).filter(|n| n != ".codex").unwrap_or_else(|| "default".into());
        wt::write_state(dev, "session-accounts", key, &format!("codex:{name}"))?;
        if wtp.join(CODEX_SESSION).is_file() {
            wt::write_state(dev, "session-ids", &format!("{key}.codex"), "codex")?;
        }
        return Ok(());
    }
    if let Some(a) = read(wtp.join(ACCOUNT)) {
        let label = Path::new(&a).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "default".into());
        wt::write_state(dev, "session-accounts", key, &label)?;
    }
    Ok(())
}

/// Our session state → the worktree's own files, so the other install resumes the same conversation.
pub fn export(dev: &Path, id: &str, key: &str) -> Result<()> {
    if !is_linked(dev, id) {
        return Ok(());
    }
    let wtp = paths::worktree_path(dev, id);
    let label = wt::read_state(dev, "session-accounts", key).unwrap_or_else(|| "default".into());
    if label.contains(':') {
        return Ok(()); // Codex: the other install tracks that itself
    }
    if let Some(sid) = wt::read_state(dev, "session-ids", key) {
        std::fs::write(wtp.join(SESSION), sid)?;
    }
    let dir = if label == "default" { String::new() } else { gitx::s(&paths::home_dir()?.join(".claude-accounts").join(label)) };
    Ok(std::fs::write(wtp.join(ACCOUNT), dir)?)
}

/// The conversation changed under us (`/clear`): keep the shared file current.
pub fn note_session(dev: &Path, id: &str, root: &Path, session: &str) {
    if !session.is_empty() && !root.starts_with(dev) && is_linked(dev, id) && read(root.join(SESSION)).as_deref() != Some(session) {
        let _ = std::fs::write(root.join(SESSION), session);
    }
}

/// A Claude session in `wtp` that isn't ours: two on one conversation would overwrite each other.
pub fn open_elsewhere(dev: &Path, wtp: &Path) -> Option<u32> {
    crate::sys::foreign_session_in(dev, wtp)
}

/// Before a linked worktree's folder is moved or deleted.
pub fn require_closed(dev: &Path, id: &str) -> Result<()> {
    match open_elsewhere(dev, &paths::worktree_path(dev, id)).filter(|_| is_linked(dev, id)) {
        Some(pid) => bail!("{id} is open outside this install (Claude, pid {pid}). Close it there first"),
        None => Ok(()),
    }
}

// --- archived stubs --------------------------------------------------------------------------------------

/// Bring an archived worktree back to the active folder of the install it belongs to.
pub fn restore(dev: &Path, slug: &str, name: &str) -> Result<PathBuf> {
    let (root, arc) = archived(dev, slug, name).with_context(|| format!("no archived worktree '{slug}/{name}'"))?;
    let wtp = under(&root, &format!("{slug}/{name}"));
    if wtp.exists() {
        bail!("{} already exists", wtp.display());
    }
    std::fs::create_dir_all(wtp.parent().unwrap())?;
    if arc.join(".git").exists() {
        if paths::repo_less(slug) {
            std::fs::rename(&arc, &wtp)?;
        } else {
            gitx::out(&["-C", &gitx::s(&gitx::require_repo(dev, slug)?), "worktree", "move", &gitx::s(&arc), &gitx::s(&wtp)])?;
        }
    } else {
        rebuild(&arc, &wtp)?;
    }
    let mut p = arc.parent().map(Path::to_path_buf);
    while let Some(d) = p.filter(|d| d.starts_with(root.join("worktrees")) && std::fs::remove_dir(d).is_ok()) {
        p = d.parent().map(Path::to_path_buf);
    }
    Ok(wtp)
}

/// Check the pinned commit out again, re-apply uncommitted work, put the notes back, drop the stub.
fn rebuild(stub: &Path, wtp: &Path) -> Result<()> {
    let text = std::fs::read_to_string(stub.join(STUB))?;
    let m: BTreeMap<&str, &str> = text.lines().filter_map(|l| l.trim_end().split_once('=')).collect();
    let get = |k: &str| m.get(k).copied().filter(|v| !v.is_empty());
    let clone = get("clone").context("the archive names no clone")?;
    let head = get("head").context("the archive names no commit")?;
    if !Path::new(clone).is_dir() {
        bail!("its clone {clone} is gone");
    }
    let git = |args: &[&str]| gitx::out(&[&["-c", "safe.bareRepository=all", "-C", clone], args].concat());
    for c in [Some(head), get("base"), get("wip")].into_iter().flatten() {
        git(&["cat-file", "-e", &format!("{c}^{{commit}}")]).with_context(|| format!("pinned commit {c} is missing from {clone}"))?;
    }
    let w = gitx::s(wtp);
    let mut at_head = true;
    match get("branch") {
        None => { git(&["worktree", "add", "--detach", &w, head])?; }
        Some(b) => match git(&["rev-parse", "--verify", "--quiet", &format!("refs/heads/{b}")]) {
            Ok(tip) => {
                at_head = tip.trim() == head;
                if !at_head {
                    eprintln!("warning: branch '{b}' has moved since it was archived; keeping the branch. The archived state is pinned at {}", get("pins").unwrap_or(head));
                }
                git(&["worktree", "add", &w, b])?;
            }
            Err(_) => { git(&["worktree", "add", "-b", b, &w, head])?; }
        },
    }
    if let (Some(wip), true) = (get("wip"), at_head) {
        let applied = gitx::out(&["-C", &w, "read-tree", "-u", "--reset", wip]).and_then(|_| gitx::out(&["-C", &w, "reset", "-q"]));
        if applied.is_err() {
            eprintln!("warning: couldn't re-apply the archived uncommitted work (pinned at {wip})");
        }
    }
    for e in std::fs::read_dir(stub)?.flatten() {
        let n = e.file_name();
        if n == STUB || n == ".git" {
            continue;
        }
        let to = wtp.join(&n);
        if e.path().is_dir() { crate::agent::copy_dir(&e.path(), &to)?; } else { std::fs::copy(e.path(), &to)?; }
    }
    if let Some(p) = get("pins") {
        std::fs::write(wtp.join(".claude-base"), format!("{p}/base\n"))?;
    }
    Ok(std::fs::remove_dir_all(stub)?)
}

/// Every archived worktree, here and in linked installs: `[{ slug, name }]`.
pub fn list_archived(dev: &Path) -> Vec<(String, String)> {
    fn walk(dir: &Path, rel: &str, depth: usize, out: &mut Vec<String>) {
        if !rel.is_empty() && (dir.join(".git").exists() || dir.join(STUB).is_file()) {
            return out.push(rel.into());
        }
        if depth > 4 {
            return;
        }
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten().filter(|e| e.path().is_dir()) {
            let n = e.file_name().to_string_lossy().to_string();
            walk(&e.path(), &if rel.is_empty() { n } else { format!("{rel}/{n}") }, depth + 1, out);
        }
    }
    let mut all = std::collections::BTreeSet::new();
    for r in std::iter::once(dev.to_path_buf()).chain(roots(dev)) {
        for s in std::fs::read_dir(r.join("worktrees")).into_iter().flatten().flatten() {
            let mut names = vec![];
            walk(&s.path().join("archive"), "", 0, &mut names);
            all.extend(names.into_iter().map(|n| (s.file_name().to_string_lossy().to_string(), n)));
        }
    }
    all.into_iter().collect()
}

// --- wtd migrate ----------------------------------------------------------------------------------------

fn is_install(dir: &Path) -> bool {
    dir.join(".wtd").is_dir() && dir.join("worktrees").is_dir()
}

fn summary(dir: &Path) -> Value {
    let active = crate::daemon::scan::scan_root(dir);
    let mut repos: BTreeMap<String, usize> = BTreeMap::new();
    for w in &active {
        *repos.entry(w.slug.clone()).or_default() += 1;
    }
    json!({ "path": gitx::s(dir), "active": active.len(), "archived": list_archived(dir).len(), "repos": repos })
}

fn tsv(p: PathBuf) -> Vec<(String, String)> {
    std::fs::read_to_string(p).unwrap_or_default().lines().filter(|l| !l.starts_with('#'))
        .filter_map(|l| l.split_once('\t')).map(|(a, b)| (a.trim().to_string(), b.trim().to_string()))
        .filter(|(a, b)| !a.is_empty() && !b.is_empty()).collect()
}

/// `WTD_REPOS_DIR="$HOME/src"` from the shell snippet the bash tooling keeps its settings in.
fn shell_setting(text: &str, key: &str, home: &str) -> Option<String> {
    let v = text.lines().rev().find_map(|l| l.trim().strip_prefix(key)?.strip_prefix('='))?;
    let v = v.trim().trim_matches(['"', '\'']).replace("${HOME}", home).replace("$HOME", home);
    (!v.is_empty()).then_some(v)
}

/// Settings of the other install that this one doesn't have yet.
fn adopt_settings(cfg: &mut Value, home: &Path) {
    let old = home.join(".config").join("wtd");
    if cfg.get("reposDir").is_none() {
        let t = std::fs::read_to_string(old.join("config")).unwrap_or_default();
        if let Some(d) = shell_setting(&t, "WTD_REPOS_DIR", &home.to_string_lossy()).filter(|d| Path::new(d).is_dir()) {
            cfg["reposDir"] = json!(d);
        }
    }
    for (slug, v) in tsv(old.join("boards.tsv")) {
        if cfg["boards"].get(&slug).is_none() && crate::boards::parse(&v).is_some() {
            cfg["boards"][&slug] = json!(v);
        }
    }
    for (slug, b) in tsv(old.join("repo-bases.tsv")) {
        if cfg["repos"][&slug].get("base").is_none() {
            cfg["repos"][&slug]["base"] = json!(b);
        }
    }
}

pub fn main(args: &[String]) -> Result<i32> {
    let dev = paths::dev_root()?;
    let home = paths::home_dir()?;
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    match a.as_slice() {
        [] | ["scan"] => {
            let linked = roots(&dev);
            let found: Vec<Value> = [home.join("dev"), home.join("dev").join("worktree-dev")].iter()
                .filter(|d| is_install(d) && **d != dev && !linked.contains(d)).map(|d| summary(d)).collect();
            settings::out(json!({ "linked": linked.iter().map(|d| summary(d)).collect::<Vec<_>>(), "found": found }))?;
        }
        ["link", dir] => {
            let dir = std::fs::canonicalize(paths::normalize(dir)).map(|p| PathBuf::from(p.to_string_lossy().trim_start_matches(r"\\?\"))).with_context(|| format!("no folder {dir}"))?;
            if !is_install(&dir) || dir == dev {
                bail!("{} isn't another worktree-dev folder (it needs .wtd and worktrees)", dir.display());
            }
            settings::update_config(&dev, |cfg| {
                adopt_settings(cfg, &home);
                let have = roots(&dev).contains(&dir);
                if !cfg["linked"].is_array() {
                    cfg["linked"] = json!([]);
                }
                if !have {
                    cfg["linked"].as_array_mut().unwrap().push(json!(gitx::s(&dir)));
                }
            })?;
            rescan();
            let mut s = summary(&dir);
            let missing: Vec<&String> = s["repos"].as_object().unwrap().keys().filter(|r| !paths::repo_less(r) && crate::repos::find(&dev, r).is_none()).collect();
            s["missing_repos"] = json!(missing);
            settings::out(s)?;
        }
        ["unlink", dir] => {
            let dir = paths::normalize(dir);
            settings::update_config(&dev, |cfg| {
                if let Some(l) = cfg.get_mut("linked").and_then(Value::as_array_mut) {
                    l.retain(|v| v.as_str().map(paths::normalize).as_ref() != Some(&dir));
                }
            })?;
            rescan();
            settings::out(json!({ "ok": true }))?;
        }
        _ => bail!("usage: wtd migrate scan | link <dir> | unlink <dir>"),
    }
    Ok(0)
}

fn rescan() {
    if let Ok(Some(mut c)) = crate::client::Client::connect() {
        let _ = c.request(wtd_core::protocol::method::REFRESH, json!({ "id": null, "rescan": true }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(n: &str) -> PathBuf {
        let t = std::env::temp_dir().join(format!("wtd-linked-{n}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        std::fs::create_dir_all(&t).unwrap();
        crate::updater::strip_verbatim(&std::fs::canonicalize(t).unwrap())
    }

    fn install(t: &Path, n: &str) -> PathBuf {
        let d = t.join(n);
        std::fs::create_dir_all(d.join(".wtd")).unwrap();
        std::fs::create_dir_all(d.join("worktrees")).unwrap();
        d
    }

    #[test]
    fn a_linked_worktree_resolves_both_ways_and_keeps_its_place() {
        let t = tmp("resolve");
        let (new, old) = (install(&t, "new"), install(&t, "old"));
        let w = old.join("worktrees/app/feat/x");
        std::fs::create_dir_all(w.join("src")).unwrap();
        std::fs::write(w.join(".git"), "gitdir: x").unwrap();
        assert!(paths::resolve_worktree(&new, &w).is_none(), "not linked yet");
        settings::save_config(&new, &json!({ "linked": [old.to_string_lossy()] })).unwrap();
        assert_eq!(paths::worktree_path(&new, "app/feat/x"), w);
        assert_eq!(paths::resolve_worktree(&new, &w.join("src")).unwrap().id, "app/feat/x");
        assert!(is_linked(&new, "app/feat/x") && !is_linked(&new, "app/feat/y"));
        assert_eq!(paths::worktree_path(&new, "app/feat/y"), new.join("worktrees/app/feat/y"), "new worktrees are ours");
        assert!(crate::daemon::scan::scan(&new).iter().any(|r| r.id == "app/feat/x" && Path::new(&r.path) == w));

        std::fs::write(w.join(SESSION), "abc").unwrap();
        std::fs::write(w.join(ACCOUNT), "/home/u/.claude-accounts/alt").unwrap();
        import(&new, &w, "k").unwrap();
        assert_eq!(wt::read_state(&new, "session-ids", "k").as_deref(), Some("abc"));
        assert_eq!(wt::read_state(&new, "session-accounts", "k").as_deref(), Some("alt"));
        wt::write_state(&new, "session-ids", "k", "def").unwrap();
        wt::write_state(&new, "session-accounts", "k", "default").unwrap();
        export(&new, "app/feat/x", "k").unwrap();
        assert_eq!((read(w.join(SESSION)).unwrap(), read(w.join(ACCOUNT)).unwrap()), ("def".into(), String::new()));
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(w.join(CODEX_ACCOUNT), "").unwrap();
        std::fs::write(w.join(CODEX_SESSION), "s").unwrap();
        import(&new, &w, "k").unwrap();
        assert_eq!(wt::read_state(&new, "session-accounts", "k").as_deref(), Some("codex:default"));
        assert_eq!(wt::read_state(&new, "session-ids", "k.codex").as_deref(), Some("codex"));
        std::fs::remove_dir_all(&t).ok();
    }

    #[test]
    fn rebuilds_an_archived_stub_with_its_uncommitted_work() {
        let t = tmp("stub");
        let (new, old) = (install(&t, "new"), install(&t, "old"));
        settings::save_config(&new, &json!({ "linked": [old.to_string_lossy()] })).unwrap();
        let c = t.join("clone");
        std::fs::create_dir_all(&c).unwrap();
        let g = |a: &[&str]| gitx::out(&[&["-C", c.to_str().unwrap(), "-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "core.hooksPath=/dev/null"], a].concat()).unwrap().trim().to_string();
        g(&["init", "-q", "-b", "main"]);
        std::fs::write(c.join("a"), "1").unwrap();
        g(&["add", "a"]);
        g(&["commit", "-qm", "one"]);
        let head = g(&["rev-parse", "HEAD"]);
        std::fs::write(c.join("a"), "wip").unwrap();
        g(&["commit", "-qam", "wip"]);
        let wip = g(&["rev-parse", "HEAD"]);
        g(&["reset", "-q", "--hard", &head]);
        let stub = old.join("worktrees/app/archive/feat/z");
        std::fs::create_dir_all(stub.join(".claude/plans")).unwrap();
        std::fs::write(stub.join(".claude/plans/active-plan.md"), "# P").unwrap();
        std::fs::write(stub.join(STUB), format!("branch=feat/z\nhead={head}\nbase={head}\nwip={wip}\nclone={}\npins=refs/x\n", c.display())).unwrap();
        assert_eq!(list_archived(&new), [("app".to_string(), "feat/z".to_string())]);
        let w = restore(&new, "app", "feat/z").unwrap();
        assert_eq!(w, old.join("worktrees/app/feat/z"));
        assert_eq!(std::fs::read_to_string(w.join("a")).unwrap(), "wip");
        assert!(gitx::out(&["-C", w.to_str().unwrap(), "status", "--porcelain", "a"]).unwrap().contains("a"), "uncommitted again");
        assert!(w.join(".claude/plans/active-plan.md").is_file() && !stub.exists());
        std::fs::remove_dir_all(&t).ok();
    }

    #[test]
    fn reads_shell_settings() {
        let t = "# x\nWTD_REPOS_DIR=\"$HOME/src\"\nOTHER=1\n";
        assert_eq!(shell_setting(t, "WTD_REPOS_DIR", "/home/u").as_deref(), Some("/home/u/src"));
        assert_eq!(shell_setting(t, "WTD_BARE_DIR", "/home/u"), None);
    }
}
