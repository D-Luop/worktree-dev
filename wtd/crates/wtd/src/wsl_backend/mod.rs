//! WSL worktrees: a separate clone per repo inside the distro, with everything (git, the agent, its
//! shells) running there through `wsl.exe`. Windows keeps only a registry of them
//! (`.wtd/state/wsl-worktrees.json`) and reads their files through `\\wsl.localhost\…`.
//! Contract: docs/wsl-platform-contract.md.

pub mod path;
pub mod launch;
pub mod repo;

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

/// Vars a WSL session gets from Windows (Linux values, no path translation). `WSL_DISTRO_NAME` is
/// never set on the Windows side; listing it carries it back out to `wtd.exe hook` through interop.
pub const SESSION_VARS: [&str; 7] = [
    "WTD_SESSION", "WTD_WORKTREE", "CLAUDE_CONFIG_DIR", "CODEX_HOME", "WSL_DISTRO_NAME",
    crate::session_env::SUBAGENT_VARS[0], crate::session_env::SUBAGENT_VARS[1],
];

pub fn wsl_exe() -> PathBuf {
    std::env::var_os("SystemRoot")
        .map(|r| PathBuf::from(r).join("System32").join("wsl.exe"))
        .filter(|p| p.is_file())
        .unwrap_or_else(|| PathBuf::from("wsl.exe"))
}

// --- command lines ---------------------------------------------------------------------------------

fn base_args(distro: &str, cd: Option<&str>) -> Vec<String> {
    let mut v = vec!["-d".to_string(), distro.to_string()];
    if let Some(d) = cd {
        v.extend(["--cd".into(), d.to_string()]);
    }
    v
}

/// `wsl.exe` args running `argv` directly (`--exec`): no Linux shell re-parses the arguments.
pub fn exec_args(distro: &str, cd: Option<&str>, argv: &[&str]) -> Vec<String> {
    let mut v = base_args(distro, cd);
    v.push("--exec".into());
    v.extend(argv.iter().map(|a| a.to_string()));
    v
}

/// `argv` under a login shell, so `~/.profile` puts `~/.local/bin`, nvm etc. on PATH (agents live there).
pub fn login_args(distro: &str, cd: Option<&str>, argv: &[String]) -> Vec<String> {
    let mut v = exec_args(distro, cd, &["bash", "-lc", r#"exec "$0" "$@""#]);
    v.extend(argv.iter().cloned());
    v
}

/// An interactive login shell (the user's default) in `cd`.
pub fn shell_args(distro: &str, cd: &str) -> Vec<String> {
    base_args(distro, Some(cd))
}

/// Stands in for an empty argument: some versions of wsl.exe refuse those (`E_INVALIDARG`).
const EMPTY: &str = "@wtd-empty@";
const RESTORE_EMPTY: &str = r#"i=$#; while [ "$i" -gt 0 ]; do a=$1; shift; [ "$a" != @wtd-empty@ ] || a=; set -- "$@" "$a"; i=$((i-1)); done
"#;

/// `sh -c <script> sh <args…>`: one `wsl.exe` round trip for a batch of commands.
pub fn sh_args(distro: &str, cd: Option<&str>, script: &str, args: &[&str]) -> Vec<String> {
    let restore = if args.contains(&"") { RESTORE_EMPTY } else { "" };
    let script = format!("{restore}{script}");
    let mut v = exec_args(distro, cd, &["sh", "-c", &script, "sh"]);
    v.extend(args.iter().map(|a| if a.is_empty() { EMPTY } else { a }.to_string()));
    v
}

/// The environment for a `wsl.exe` session: this process's (minus a parent Claude session's
/// identity, #52) with `WSLENV` replaced so only [`SESSION_VARS`] cross into the distro.
pub fn session_env(base: Vec<(String, String)>, vars: &[(&str, String)]) -> Vec<(String, String)> {
    let mut env: Vec<(String, String)> = crate::session_env::scrub(base)
        .into_iter()
        .filter(|(k, _)| !k.eq_ignore_ascii_case("WSLENV") && !SESSION_VARS.iter().any(|v| v.eq_ignore_ascii_case(k)))
        .collect();
    env.extend(vars.iter().filter(|(k, _)| SESSION_VARS.contains(k)).map(|(k, v)| (k.to_string(), v.clone())));
    env.push(("WSLENV".into(), SESSION_VARS.join(":")));
    env
}

// --- running things in a distro ------------------------------------------------------------------

pub use crate::platforms::decode_wsl_output as decode;

fn wsl(args: &[String]) -> Command {
    let mut c = Command::new(wsl_exe());
    c.args(args).env_remove("WSLENV");
    crate::sys::no_window(&mut c);
    c
}

/// Run `wsl.exe <args>`: trimmed stdout, or an error with stderr.
pub fn run(args: &[String]) -> Result<String> {
    let o = wsl(args).stdin(Stdio::null()).output().context("running wsl.exe")?;
    if !o.status.success() {
        let err = decode(&o.stderr);
        let out = decode(&o.stdout);
        bail!("{}", if err.trim().is_empty() { out.trim().to_string() } else { err.trim().to_string() });
    }
    Ok(decode(&o.stdout).trim_end().to_string())
}

/// [`run`] with progress on this terminal (clone / fetch / worktree add).
pub fn run_visible(args: &[String]) -> Result<()> {
    let st = wsl(args).stdin(Stdio::null()).status().context("running wsl.exe")?;
    if !st.success() {
        bail!("wsl.exe {} failed", args.iter().skip(2).cloned().collect::<Vec<_>>().join(" "));
    }
    Ok(())
}

fn list(extra: &[&str]) -> Vec<String> {
    let mut args = vec!["-l", "-q"];
    args.extend_from_slice(extra);
    let mut c = Command::new(wsl_exe());
    c.args(&args).stdin(Stdio::null()).stderr(Stdio::null());
    crate::sys::no_window(&mut c);
    match c.output() {
        Ok(o) if o.status.success() => crate::platforms::parse_distros(&o.stdout),
        _ => vec![],
    }
}

pub fn distros() -> Vec<String> {
    list(&[])
}

pub fn running_distros() -> Vec<String> {
    list(&["--running"])
}

/// Whether a distro is up; `None` when WSL itself doesn't say (it hangs, or answers with a service error).
/// With no distro running the listing fails too, but without an error code.
pub fn is_running(distro: &str) -> Option<bool> {
    let mut c = Command::new(wsl_exe());
    c.args(["-l", "-q", "--running"]);
    let (ok, out) = crate::platforms::output_within(c, std::time::Duration::from_secs(10)).ok()?;
    if !ok && decode(&out).contains("Wsl/Service") {
        return None;
    }
    Some(ok && crate::platforms::parse_distros(&out).iter().any(|r| r.eq_ignore_ascii_case(distro)))
}

/// Running distros, re-asked at most every 15 s (the daemon's scans and git sweeps both ask).
pub fn running_cached() -> Vec<String> {
    static CACHE: std::sync::Mutex<Option<(std::time::Instant, Vec<String>)>> = std::sync::Mutex::new(None);
    let mut c = CACHE.lock().unwrap_or_else(|p| p.into_inner());
    match &*c {
        Some((at, v)) if at.elapsed() < std::time::Duration::from_secs(15) => v.clone(),
        _ => {
            let v = running_distros();
            *c = Some((std::time::Instant::now(), v.clone()));
            v
        }
    }
}

/// The distro a `wtd.exe` started through WSL interop was called from: `WSL_DISTRO_NAME` (forwarded
/// by the WSLENV our sessions set), else the `\\wsl.localhost\<distro>\…` cwd interop gives us.
pub fn caller_distro() -> Option<String> {
    if cfg!(unix) {
        return None; // the distro's own wtd: its paths are already right
    }
    std::env::var("WSL_DISTRO_NAME")
        .ok()
        .filter(|d| !d.is_empty())
        .or_else(|| std::env::current_dir().ok().and_then(|c| path::from_unc(&c.to_string_lossy())).map(|(d, _)| d))
}

// --- per-distro dev root -----------------------------------------------------------------------------

fn distro_setting(dev: &Path, distro: &str, key: &str) -> Option<String> {
    let cfg = crate::settings::load_config(dev);
    cfg.pointer(&format!("/wsl/{distro}/{key}")).and_then(|v| v.as_str()).filter(|s| path::is_linux_abs(s)).map(|s| s.trim_end_matches('/').to_string())
}

fn record_setting(dev: &Path, distro: &str, key: &str, value: &str) -> Result<()> {
    let (d, k, v) = (distro.to_string(), key.to_string(), value.to_string());
    crate::settings::update_config(dev, move |c| {
        if !c.get("wsl").is_some_and(|v| v.is_object()) {
            c["wsl"] = serde_json::json!({});
        }
        if !c["wsl"].get(&d).is_some_and(|v| v.is_object()) {
            c["wsl"][&d] = serde_json::json!({});
        }
        c["wsl"][&d][&k] = serde_json::json!(v);
    })
}

/// The default user's `$HOME` in the distro (asked once, then kept in `config.json → wsl.<distro>.home`).
pub fn home(dev: &Path, distro: &str) -> Result<String> {
    if let Some(h) = distro_setting(dev, distro, "home") {
        return Ok(h);
    }
    let home = run(&exec_args(distro, None, &["sh", "-c", r#"printf %s "$HOME""#])).with_context(|| format!("reaching WSL distro '{distro}'"))?;
    if !path::is_linux_abs(&home) {
        bail!("WSL distro '{distro}' reported no usable $HOME ({home:?})");
    }
    record_setting(dev, distro, "home", &home)?;
    Ok(home)
}

/// The distro's dev root: `config.json → wsl.<distro>.root`, else `$HOME/dev/worktree-dev` (recorded
/// on first use, so it stays put).
pub fn dev_root(dev: &Path, distro: &str) -> Result<String> {
    if let Some(r) = distro_setting(dev, distro, "root") {
        return Ok(r);
    }
    let root = path::join(&home(dev, distro)?, "dev/worktree-dev");
    record_setting(dev, distro, "root", &root)?;
    Ok(root)
}

pub struct Layout {
    pub root: String,
}

impl Layout {
    pub fn bare(&self, slug: &str) -> String {
        path::join(&self.root, &format!("repos/{slug}/.bare"))
    }
    pub fn worktree(&self, slug: &str, name: &str) -> String {
        path::join(&self.root, &format!("worktrees/{slug}/{name}"))
    }
    pub fn archived(&self, slug: &str, name: &str) -> String {
        path::join(&self.root, &format!("worktrees/{slug}/archive/{name}"))
    }
    pub fn reference(&self, slug: &str, branch: &str) -> String {
        path::join(&self.root, &format!("refs/{slug}/{branch}"))
    }
}

// --- registry of WSL worktrees (Windows side) --------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub id: String,
    pub slug: String,
    pub name: String,
    pub distro: String,
    /// Path inside the distro (the archive location while `archived`).
    pub wsl_path: String,
    #[serde(default)]
    pub archived: bool,
}

impl Entry {
    /// The Windows view of the worktree folder.
    pub fn unc(&self) -> PathBuf {
        path::unc(&self.distro, &self.wsl_path)
    }
    pub fn platform(&self) -> wtd_core::model::Platform {
        wtd_core::model::Platform::Wsl(self.distro.clone())
    }
}

fn registry_file(dev: &Path) -> PathBuf {
    crate::paths::state_dir(dev).join("wsl-worktrees.json")
}

pub fn load(dev: &Path) -> Vec<Entry> {
    std::fs::read_to_string(registry_file(dev)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn save(dev: &Path, entries: &[Entry]) -> Result<()> {
    let f = registry_file(dev);
    std::fs::create_dir_all(f.parent().unwrap())?;
    let tmp = f.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(entries)? + "\n")?;
    std::fs::rename(&tmp, &f)?;
    Ok(())
}

/// The active (not archived) WSL worktree with this id.
pub fn find(dev: &Path, id: &str) -> Option<Entry> {
    load(dev).into_iter().find(|e| e.id == id && !e.archived)
}

pub fn find_any(dev: &Path, id: &str) -> Option<Entry> {
    load(dev).into_iter().find(|e| e.id == id)
}

pub fn upsert(dev: &Path, e: Entry) -> Result<()> {
    let mut all = load(dev);
    all.retain(|x| x.id != e.id);
    all.push(e);
    all.sort_by(|a, b| a.id.cmp(&b.id));
    save(dev, &all)
}

pub fn unregister(dev: &Path, id: &str) -> Result<()> {
    let mut all = load(dev);
    let n = all.len();
    all.retain(|x| x.id != id);
    if all.len() != n {
        save(dev, &all)?;
    }
    Ok(())
}

/// The registered worktree a path belongs to: a `\\wsl.localhost\…` view, or a Linux path (with the
/// distro it came from) — the deepest registered root containing it.
pub fn resolve(dev: &Path, distro: &str, linux: &str) -> Option<Entry> {
    load(dev)
        .into_iter()
        .filter(|e| !e.archived && e.distro.eq_ignore_ascii_case(distro))
        .filter(|e| linux == e.wsl_path || linux.starts_with(&format!("{}/", e.wsl_path.trim_end_matches('/'))))
        .max_by_key(|e| e.wsl_path.len())
}

pub fn resolve_host_path(dev: &Path, p: &Path) -> Option<Entry> {
    let (distro, linux) = path::from_unc(&p.to_string_lossy())?;
    resolve(dev, &distro, &linux)
}

// --- lifecycle ---------------------------------------------------------------------------------------

pub fn layout(dev: &Path, distro: &str) -> Result<Layout> {
    Ok(Layout { root: dev_root(dev, distro)? })
}

/// The git dir worktrees in `distro` are cut from: the user's own clone when the repos folder is in that
/// distro, else the one kept under the distro's dev root.
fn source(layout: &Layout, distro: &str, r: &crate::repos::Repo) -> (String, bool) {
    match r.wsl().filter(|(d, _)| d.eq_ignore_ascii_case(distro)) {
        Some((_, clone)) => (path::join(&clone, ".git"), true),
        None => (layout.bare(&r.slug), false),
    }
}

pub fn git_dir(dev: &Path, distro: &str, slug: &str) -> Result<String> {
    Ok(source(&layout(dev, distro)?, distro, &crate::repos::require(dev, slug)?).0)
}

/// [`source`], cloned and set up if needed.
fn ensure_source(dev: &Path, sh: &repo::Sh, layout: &Layout, distro: &str, slug: &str) -> Result<String> {
    let r = crate::repos::require(dev, slug)?;
    let (git_dir, own) = source(layout, distro, &r);
    let remote = if own { r.url.clone() } else { repo::remote_for(&r.url)? };
    // an isolated install leaves the hooks and config of a clone it shares alone, as `repos::prepare` does
    repo::ensure_repo(sh, dev, &git_dir, &remote, own && crate::isolated::name(dev).is_some())?;
    Ok(git_dir)
}

/// Clone the repo into the distro if needed and check out `<slug>/<name>` there; registers it.
/// Returns the entry and whether the worktree was just created.
pub fn create(dev: &Path, distro: &str, slug: &str, name: &str, base: Option<&str>) -> Result<(Entry, bool)> {
    let id = format!("{slug}/{name}");
    if crate::paths::repo_less(slug) {
        bail!("planning agents and delegators run on Windows; only repo worktrees can live in WSL");
    }
    if crate::paths::worktree_path(dev, &id).exists() {
        bail!("'{id}' already has a Windows worktree; one branch can't have both a Windows and a WSL worktree");
    }
    if let Some(e) = find_any(dev, &id).filter(|e| !e.distro.eq_ignore_ascii_case(distro)) {
        bail!("'{id}' is already a WSL worktree in '{}'", e.distro);
    }
    let layout = layout(dev, distro)?;
    let sh = repo::Sh::Wsl(distro.to_string());
    let git_dir = ensure_source(dev, &sh, &layout, distro, slug)?;
    let wsl_path = layout.worktree(slug, name);
    let created = repo::create_worktree(&sh, &git_dir, &wsl_path, name, base, crate::repos::base(dev, slug).as_deref())?;
    let e = Entry { id, slug: slug.into(), name: name.into(), distro: distro.into(), wsl_path, archived: false };
    upsert(dev, e.clone())?;
    Ok((e, created))
}

pub fn remove(dev: &Path, e: &Entry, force: bool, delete_branch: bool) -> Result<Vec<String>> {
    let layout = layout(dev, &e.distro)?;
    let log = repo::remove(&repo::Sh::Wsl(e.distro.clone()), &layout, e, force, delete_branch)?;
    unregister(dev, &e.id)?;
    crate::wt::forget_worktree_state(dev, &e.slug, &e.name);
    Ok(log)
}

/// Move to `worktrees/<slug>/archive/<name>` inside the distro (branch kept); it leaves the roster.
pub fn archive(dev: &Path, e: &Entry) -> Result<Entry> {
    let layout = layout(dev, &e.distro)?;
    let to = layout.archived(&e.slug, &e.name);
    repo::move_worktree(&repo::Sh::Wsl(e.distro.clone()), &layout, &e.slug, &e.wsl_path, &to)?;
    let arc = Entry { wsl_path: to, archived: true, ..e.clone() };
    upsert(dev, arc.clone())?;
    crate::wt::forget_state(dev, "status", &wtd_core::model::id_to_key(&e.id));
    Ok(arc)
}

pub fn restore(dev: &Path, e: &Entry) -> Result<Entry> {
    let layout = layout(dev, &e.distro)?;
    let to = layout.worktree(&e.slug, &e.name);
    repo::move_worktree(&repo::Sh::Wsl(e.distro.clone()), &layout, &e.slug, &e.wsl_path, &to)?;
    let back = Entry { wsl_path: to, archived: false, ..e.clone() };
    upsert(dev, back.clone())?;
    Ok(back)
}

/// A read-only checkout of `slug@branch` inside the distro (`<root>/refs/<slug>/<branch>`), cloning the
/// repo there first if needed. Returns its Linux path.
pub fn ensure_ref(dev: &Path, distro: &str, slug: &str, branch: Option<&str>) -> Result<(String, String)> {
    let layout = layout(dev, distro)?;
    let sh = repo::Sh::Wsl(distro.to_string());
    let git_dir = ensure_source(dev, &sh, &layout, distro, slug)?;
    let branch = branch.map(String::from).unwrap_or_else(|| repo::default_branch(&sh, &git_dir));
    let p = layout.reference(slug, &branch);
    repo::ensure_ref(&sh, &git_dir, &p, &branch)?;
    Ok((branch, p))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sv(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn command_lines() {
        assert_eq!(exec_args("Ubuntu", Some("/home/u/w"), &["git", "status", "--porcelain=v2"]), sv(&["-d", "Ubuntu", "--cd", "/home/u/w", "--exec", "git", "status", "--porcelain=v2"]));
        assert_eq!(
            login_args("Ubuntu", Some("/w"), &sv(&["claude", "--permission-mode", "auto", "fix the 'bug'"])),
            sv(&["-d", "Ubuntu", "--cd", "/w", "--exec", "bash", "-lc", r#"exec "$0" "$@""#, "claude", "--permission-mode", "auto", "fix the 'bug'"])
        );
        assert_eq!(shell_args("Debian", "/w"), sv(&["-d", "Debian", "--cd", "/w"]));
        assert_eq!(sh_args("U", None, "echo \"$1\"", &["a b"]), sv(&["-d", "U", "--exec", "sh", "-c", "echo \"$1\"", "sh", "a b"]));
    }

    #[test]
    fn empty_arguments_survive_wsl_exe() {
        let v = sh_args("U", None, r#"printf '%s|' "$#" "$@""#, &["a b", "", "c", ""]);
        assert!(v.iter().all(|a| !a.is_empty()));
        // what runs inside the distro, with this machine's sh
        let Ok(o) = Command::new("sh").args(&v[4..]).env("MSYS2_ARG_CONV_EXCL", "*").output() else { return };
        assert_eq!(String::from_utf8_lossy(&o.stdout), "4|a b||c||");
    }

    #[test]
    fn session_env_passes_only_whats_needed() {
        let base = sv(&["PATH", "SystemRoot", "WSLENV", "CLAUDE_CODE_CHILD_SESSION", "CLAUDE_CONFIG_DIR", "CLAUDECODE"]).into_iter().map(|k| (k, "win".to_string())).collect();
        let env = session_env(base, &[("WTD_WORKTREE", "r/feat/x".into()), ("CLAUDE_CONFIG_DIR", "/home/u/.claude-accounts/a".into()), ("NOT_ALLOWED", "x".into())]);
        let get = |k: &str| env.iter().filter(|(n, _)| n == k).map(|(_, v)| v.as_str()).collect::<Vec<_>>();
        assert_eq!(get("WSLENV"), ["WTD_SESSION:WTD_WORKTREE:CLAUDE_CONFIG_DIR:CODEX_HOME:WSL_DISTRO_NAME:CLAUDE_CODE_SUBAGENT_MODEL:CLAUDE_CODE_SUBAGENT_MODEL_FORCE"]);
        assert_eq!(get("CLAUDE_CONFIG_DIR"), ["/home/u/.claude-accounts/a"], "the Windows value never reaches the distro");
        assert_eq!(get("WTD_WORKTREE"), ["r/feat/x"]);
        assert!(get("CLAUDE_CODE_CHILD_SESSION").is_empty() && get("CLAUDECODE").is_empty() && get("NOT_ALLOWED").is_empty());
        assert_eq!(get("SystemRoot"), ["win"]);
    }

    #[test]
    fn layout_paths() {
        let l = Layout { root: "/home/u/dev/worktree-dev".into() };
        assert_eq!(l.bare("r"), "/home/u/dev/worktree-dev/repos/r/.bare");
        assert_eq!(l.worktree("r", "feat/x"), "/home/u/dev/worktree-dev/worktrees/r/feat/x");
        assert_eq!(l.archived("r", "feat/x"), "/home/u/dev/worktree-dev/worktrees/r/archive/feat/x");
        assert_eq!(l.reference("r", "main"), "/home/u/dev/worktree-dev/refs/r/main");
    }

    #[test]
    fn registry_resolves_paths() {
        let t = std::env::temp_dir().join(format!("wtd-wslreg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        let e = |id: &str, p: &str| Entry { id: id.into(), slug: "r".into(), name: id[2..].into(), distro: "Ubuntu".into(), wsl_path: p.into(), archived: false };
        upsert(&t, e("r/feat/x", "/home/u/dev/worktree-dev/worktrees/r/feat/x")).unwrap();
        upsert(&t, e("r/feat/xy", "/home/u/dev/worktree-dev/worktrees/r/feat/xy")).unwrap();
        assert_eq!(resolve(&t, "ubuntu", "/home/u/dev/worktree-dev/worktrees/r/feat/x/src").unwrap().id, "r/feat/x");
        assert_eq!(resolve(&t, "Ubuntu", "/home/u/dev/worktree-dev/worktrees/r/feat/xy").unwrap().id, "r/feat/xy");
        assert!(resolve(&t, "Debian", "/home/u/dev/worktree-dev/worktrees/r/feat/x").is_none());
        let unc = path::unc("Ubuntu", "/home/u/dev/worktree-dev/worktrees/r/feat/x/a");
        assert_eq!(resolve_host_path(&t, &unc).unwrap().id, "r/feat/x");
        let mut arc = e("r/feat/x", "/home/u/dev/worktree-dev/worktrees/r/archive/feat/x");
        arc.archived = true;
        upsert(&t, arc).unwrap();
        assert!(find(&t, "r/feat/x").is_none() && find_any(&t, "r/feat/x").is_some());
        unregister(&t, "r/feat/xy").unwrap();
        assert_eq!(load(&t).len(), 1);
        std::fs::remove_dir_all(&t).ok();
    }
}
