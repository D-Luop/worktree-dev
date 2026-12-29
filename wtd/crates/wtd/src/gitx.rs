//! Git plumbing shared by the CLI commands: our bare repos (`repos/<slug>/.bare`), worktree paths,
//! default branches, and the read-only reference checkouts under `refs/<slug>/<branch>`.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{bail, Context, Result};

use crate::sys;

/// `git -c safe.bareRepository=all …` (VSCode injects `explicit`, which breaks bare repos).
pub fn git() -> Command {
    let mut c = Command::new("git");
    c.arg("-c").arg("safe.bareRepository=all");
    sys::no_window(&mut c);
    c
}

/// `git <args>`, run inside the distro when `-C` names a folder there (a `\\wsl.localhost\…` path):
/// Windows' git is slow over that share and refuses a clone another user owns.
fn command(args: &[&str]) -> Command {
    let Some(a) = in_distro(args) else {
        let mut c = git();
        c.args(args);
        return c;
    };
    let mut c = Command::new(crate::wsl_backend::wsl_exe());
    c.args(a).env_remove("WSLENV");
    sys::no_window(&mut c);
    c
}

fn in_distro(args: &[&str]) -> Option<Vec<String>> {
    let ["-C", dir, rest @ ..] = args else { return None };
    let (distro, linux) = crate::wsl_backend::path::from_unc(dir)?;
    let argv = [&["git", "-c", "safe.bareRepository=all"], rest].concat();
    Some(crate::wsl_backend::exec_args(&distro, Some(&linux), &argv))
}

/// Run git with inherited stdio (progress visible); error if it fails.
pub fn run(args: &[&str]) -> Result<()> {
    let st = command(args).stdin(Stdio::null()).status().context("running git")?;
    if !st.success() {
        bail!("git {} failed", args.join(" "));
    }
    Ok(())
}

/// Run git quietly; Ok(true) on success.
pub fn ok(args: &[&str]) -> bool {
    command(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success())
}

/// Trimmed stdout, or an error carrying git's stderr.
pub fn out(args: &[&str]) -> Result<String> {
    let o = command(args).stdin(Stdio::null()).output().context("running git")?;
    if !o.status.success() {
        bail!("git {}: {}", args.join(" "), String::from_utf8_lossy(&o.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&o.stdout).trim_end().to_string())
}

pub fn bare(dev: &Path, slug: &str) -> PathBuf {
    dev.join("repos").join(slug).join(".bare")
}

pub fn s(p: &Path) -> String {
    p.to_string_lossy().to_string()
}

/// The path `git -C` should target for a repo: its registered bare, or its clone in the repos folder.
pub fn require_repo(dev: &Path, slug: &str) -> Result<PathBuf> {
    Ok(crate::repos::require(dev, slug)?.path)
}

fn repo_path(dev: &Path, slug: &str) -> PathBuf {
    crate::repos::find(dev, slug).map(|r| r.path).unwrap_or_else(|| bare(dev, slug))
}

pub fn has_origin(bare: &Path) -> bool {
    ok(&["-C", &s(bare), "remote", "get-url", "origin"])
}

/// origin/HEAD's branch, else the bare's HEAD branch (local-only repos), else `main`.
pub fn default_branch(bare: &Path) -> String {
    out(&["-C", &s(bare), "symbolic-ref", "--quiet", "refs/remotes/origin/HEAD"])
        .ok()
        .and_then(|r| r.strip_prefix("refs/remotes/origin/").map(String::from))
        .or_else(|| out(&["-C", &s(bare), "symbolic-ref", "--quiet", "HEAD"]).ok().and_then(|r| r.strip_prefix("refs/heads/").map(String::from)))
        .unwrap_or_else(|| "main".into())
}

pub fn ref_exists(bare: &Path, r: &str) -> bool {
    ok(&["-C", &s(bare), "rev-parse", "--verify", "--quiet", r])
}

// --- reference checkouts ---------------------------------------------------------------------------

/// `<slug>` or `<slug>@<branch>` → (slug, branch); a bare slug means the default branch.
pub fn parse_ref_token(dev: &Path, token: &str) -> (String, String) {
    match token.split_once('@') {
        Some((s, b)) => (s.to_string(), b.to_string()),
        None => (token.to_string(), default_branch(&repo_path(dev, token))),
    }
}

pub fn ref_path(dev: &Path, slug: &str, branch: &str) -> PathBuf {
    branch.split('/').fold(dev.join("refs").join(slug), |p, c| p.join(c))
}

/// Create or refresh a detached, read-only checkout of slug@branch under `refs/`. Returns its path.
pub fn ensure_ref(dev: &Path, slug: &str, branch: &str) -> Result<PathBuf> {
    let repo = crate::repos::require(dev, slug)?;
    if let Some((distro, _)) = repo.wsl() {
        let (_, p) = crate::wsl_backend::ensure_ref(dev, &distro, slug, Some(branch))?;
        return Ok(crate::wsl_backend::path::unc(&distro, &p));
    }
    let b = repo.path;
    let bs = s(&b);
    let _ = ok(&["-C", &bs, "fetch", "--quiet", "origin"]);
    let r = if ref_exists(&b, &format!("refs/remotes/origin/{branch}")) {
        format!("origin/{branch}")
    } else if ref_exists(&b, &format!("refs/heads/{branch}")) {
        branch.to_string()
    } else {
        bail!("branch '{branch}' not found in '{slug}' (origin or local)");
    };
    let p = ref_path(dev, slug, branch);
    if p.is_dir() {
        let _ = ok(&["-C", &s(&p), "checkout", "--quiet", "--detach", "--force", &r]);
    } else {
        std::fs::create_dir_all(p.parent().unwrap())?;
        run(&["-C", &bs, "worktree", "add", "--quiet", "--detach", &s(&p), &r])?;
    }
    Ok(p)
}

pub fn remove_ref(dev: &Path, slug: &str, branch: &str) -> bool {
    let p = ref_path(dev, slug, branch);
    if !p.is_dir() {
        return false;
    }
    let b = repo_path(dev, slug);
    if !ok(&["-C", &s(&b), "worktree", "remove", "--force", &s(&p)]) {
        let _ = crate::settings::remove_tree(&p);
        let _ = ok(&["-C", &s(&b), "worktree", "prune"]);
    }
    let _ = std::fs::remove_dir(dev.join("refs").join(slug)); // only if now empty
    true
}

/// Every loaded reference checkout: (slug@branch, path, short sha).
pub fn list_refs(dev: &Path) -> Vec<(String, PathBuf, String)> {
    let root = dev.join("refs");
    let mut v = Vec::new();
    for repo in crate::repos::all(dev) {
        let (slug, b) = (repo.slug, repo.path);
        if crate::wsl_backend::path::from_unc(&s(&b)).is_some() || !b.is_dir() {
            continue; // a clone in a distro keeps its refs there
        }
        let Ok(list) = out(&["-C", &s(&b), "worktree", "list", "--porcelain"]) else { continue };
        let mut path: Option<PathBuf> = None;
        for line in list.lines() {
            if let Some(p) = line.strip_prefix("worktree ") {
                path = Some(crate::paths::normalize(p));
            } else if let (Some(h), Some(p)) = (line.strip_prefix("HEAD "), path.as_ref()) {
                if let Ok(rel) = p.strip_prefix(&root.join(&slug)) {
                    let branch = rel.to_string_lossy().replace('\\', "/");
                    v.push((format!("{slug}@{branch}"), p.clone(), h.chars().take(10).collect()));
                }
            }
        }
    }
    v
}

pub fn ref_main(args: &[String]) -> Result<i32> {
    let dev = crate::paths::dev_root()?;
    let (sub, rest) = args.split_first().map(|(a, r)| (a.as_str(), r)).unwrap_or(("ls", &[]));
    match sub {
        "add" | "sync" | "refresh" if !rest.is_empty() => {
            for t in rest {
                let (slug, branch) = parse_ref_token(&dev, t);
                match ensure_ref(&dev, &slug, &branch) {
                    Ok(p) => println!("{:<8}{:<26}{}", if sub == "add" { "added" } else { "synced" }, format!("{slug}@{branch}"), p.display()),
                    Err(e) => eprintln!("skipping {t}: {e:#}"),
                }
            }
        }
        "sync" | "refresh" => {
            let all = list_refs(&dev);
            if all.is_empty() {
                println!("no refs loaded (add one with: ref add <slug>[@<branch>])");
            }
            for (label, _, _) in all {
                let (slug, branch) = label.split_once('@').map(|(a, b)| (a.to_string(), b.to_string())).unwrap();
                match ensure_ref(&dev, &slug, &branch) {
                    Ok(p) => println!("synced  {label:<26}{}", p.display()),
                    Err(e) => eprintln!("skipping {label}: {e:#}"),
                }
            }
        }
        "rm" | "remove" if !rest.is_empty() => {
            for t in rest {
                let (slug, branch) = parse_ref_token(&dev, t);
                println!("{} {slug}@{branch}", if remove_ref(&dev, &slug, &branch) { "removed" } else { "absent " });
            }
        }
        "ls" | "list" => {
            let all = list_refs(&dev);
            if all.is_empty() {
                println!("no refs loaded (add one with: ref add <slug>[@<branch>])");
            }
            for (label, path, sha) in all {
                println!("{label:<26}{sha:<12}{}", path.display());
            }
        }
        _ => bail!("usage: ref add|sync|rm <slug>[@<branch>]… | ref sync | ref ls"),
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_in_a_distro_runs_there() {
        let a = in_distro(&["-C", r"\\wsl.localhost\Ubuntu\home\u\Repos\app", "log", "-1"]).unwrap();
        assert_eq!(a, ["-d", "Ubuntu", "--cd", "/home/u/Repos/app", "--exec", "git", "-c", "safe.bareRepository=all", "log", "-1"]);
        assert!(in_distro(&["-C", r"C:\src\app", "log"]).is_none());
        assert!(in_distro(&["-C", "/home/u/app", "log"]).is_none());
        assert!(in_distro(&["version"]).is_none());
    }
}
