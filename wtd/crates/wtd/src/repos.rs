//! Where a repo lives. Two kinds, resolved by slug:
//!   - **registered**: `.wtd/repos.tsv` + a bare clone at `repos/<slug>/.bare` (managed by wtd)
//!   - **folder**: any git clone under the configured repos folder (`config.json` → `reposDir`), found
//!     by scanning `reposDir/<name>` and `reposDir/<group>/<name>`. Slug = the folder name. Worktrees are
//!     cut straight off the clone — nothing to register.
//!
//! A registered slug wins over a folder clone with the same name. Everything that runs git against a
//! repo uses [`Repo::path`] (`git -C` works on both kinds); per-repo git files (info/exclude, hooks)
//! live under [`Repo::admin`].

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{bail, Result};
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct Repo {
    pub slug: String,
    /// What `git -C` targets: the bare dir, or the clone's working tree.
    pub path: PathBuf,
    /// The git dir: the bare itself, or `<clone>/.git`.
    pub admin: PathBuf,
    /// `registered` | `folder`
    pub kind: &'static str,
    /// origin URL (`(local)` for a local-only registered repo, empty when a clone has no origin).
    pub url: String,
}

impl Repo {
    pub fn is_folder(&self) -> bool {
        self.kind == "folder"
    }

    /// `(distro, /linux/path)` of a clone inside a WSL distro, seen from Windows. Its git and its
    /// worktrees run in that distro.
    pub fn wsl(&self) -> Option<(String, String)> {
        if cfg!(unix) {
            return None;
        }
        crate::wsl_backend::path::from_unc(&self.path.to_string_lossy())
    }
}

/// The configured repos folder, if any.
pub fn repos_dir(dev: &Path) -> Option<PathBuf> {
    let cfg = crate::settings::load_config(dev);
    let d = cfg.get("reposDir").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty())?;
    let p = crate::paths::normalize(d.trim());
    p.is_dir().then_some(p)
}

/// `[remote "origin"] url = …` straight from a git config file (no git process).
fn origin_url(admin: &Path) -> String {
    let text = std::fs::read_to_string(admin.join("config")).unwrap_or_default();
    let mut in_origin = false;
    for l in text.lines() {
        let t = l.trim();
        if t.starts_with('[') {
            in_origin = t == "[remote \"origin\"]";
        } else if in_origin {
            if let Some(v) = t.strip_prefix("url").map(str::trim_start).and_then(|r| r.strip_prefix('=')) {
                return v.trim().to_string();
            }
        }
    }
    String::new()
}

fn is_clone(d: &Path) -> bool {
    d.join(".git").is_dir() // a worktree's .git is a file; a bare has no .git
}

fn valid_slug(s: &str) -> bool {
    crate::settings::valid_name(s) && s != "archive" && !crate::paths::repo_less(s)
}

/// Clones found under the repos folder (two levels deep), first name wins.
pub fn discovered(dev: &Path) -> Vec<Repo> {
    static SEEN: Mutex<Option<(PathBuf, Instant, Vec<Repo>)>> = Mutex::new(None);
    let Some(root) = repos_dir(dev) else { return vec![] };
    if crate::wsl_backend::path::from_unc(&root.to_string_lossy()).is_none() {
        return clones_in(&root);
    }
    // a distro's files are slow to list from Windows, and one command looks repos up many times
    if let Some((r, at, list)) = SEEN.lock().unwrap().as_ref() {
        if *r == root && at.elapsed() < Duration::from_secs(20) {
            return list.clone();
        }
    }
    let list = clones_in(&root);
    *SEEN.lock().unwrap() = Some((root, Instant::now(), list.clone()));
    list
}

fn clones_in(root: &Path) -> Vec<Repo> {
    let mut out: Vec<Repo> = vec![];
    let push = |d: PathBuf, out: &mut Vec<Repo>| {
        let slug = d.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        if !valid_slug(&slug) || out.iter().any(|r| r.slug == slug) {
            return;
        }
        let admin = d.join(".git");
        out.push(Repo { url: origin_url(&admin), slug, path: d, admin, kind: "folder" });
    };
    let mut level1: Vec<PathBuf> = std::fs::read_dir(root).map(|r| r.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect()).unwrap_or_default();
    level1.sort();
    let mut groups = vec![];
    for d in level1 {
        if d.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.')) {
            continue;
        }
        if is_clone(&d) {
            push(d, &mut out);
        } else {
            groups.push(d);
        }
    }
    for g in groups {
        let mut kids: Vec<PathBuf> = std::fs::read_dir(&g).map(|r| r.flatten().map(|e| e.path()).filter(|p| is_clone(p)).collect()).unwrap_or_default();
        kids.sort();
        for k in kids {
            push(k, &mut out);
        }
    }
    out
}

/// Registered repos first, then folder clones whose names aren't taken.
pub fn all(dev: &Path) -> Vec<Repo> {
    let mut out: Vec<Repo> = crate::settings::registered(dev)
        .into_iter()
        .map(|(slug, url)| {
            let bare = dev.join("repos").join(&slug).join(".bare");
            Repo { slug, admin: bare.clone(), path: bare, kind: "registered", url }
        })
        .collect();
    for r in discovered(dev) {
        if !out.iter().any(|x| x.slug == r.slug) {
            out.push(r);
        }
    }
    out
}

/// `owner/name` on GitHub: the repo's Settings link, else its origin URL.
pub fn github_repo(dev: &Path, slug: &str) -> Option<String> {
    let cfg = crate::settings::load_config(dev);
    if let Some(r) = cfg.pointer(&format!("/repos/{slug}/github/repo")).and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
        return Some(r.to_string());
    }
    find(dev, slug).and_then(|r| crate::settings::github_repo_from_url(&r.url))
}

/// The branch new worktrees start from and reviews compare with, when it isn't the remote's default.
pub fn base(dev: &Path, slug: &str) -> Option<String> {
    crate::settings::load_config(dev).pointer(&format!("/repos/{slug}/base")).and_then(|v| v.as_str()).filter(|s| !s.is_empty()).map(String::from)
}

pub fn find(dev: &Path, slug: &str) -> Option<Repo> {
    all(dev).into_iter().find(|r| r.slug == slug)
}

/// A repo that exists on disk, or a helpful error.
pub fn require(dev: &Path, slug: &str) -> Result<Repo> {
    match find(dev, slug) {
        Some(r) if r.path.is_dir() => Ok(r),
        Some(r) => bail!("repo '{slug}' is registered but not cloned ({} missing)", r.path.display()),
        None => {
            let known: Vec<String> = all(dev).into_iter().map(|r| r.slug).collect();
            let hint = match repos_dir(dev) {
                Some(d) => format!("Clone it into {} or add it in Settings → Repositories.", d.display()),
                None => "Add it in Settings → Repositories (or set a repos folder there).".into(),
            };
            bail!("no repo '{slug}' (known: {}). {hint}", if known.is_empty() { "none".into() } else { known.join(", ") })
        }
    }
}

/// Per-repo setup shared by both kinds (idempotent): worktree-local files git-ignored, the AI
/// attribution stripper as commit-msg, and the guardrail pre-push hook. Existing hooks that aren't
/// ours are left alone.
pub fn prepare(dev: &Path, repo: &Repo) -> Result<()> {
    if repo.wsl().is_some() {
        return Ok(()); // hooks naming a Windows program would break it; `wsl_backend::repo::ensure_repo` sets it up
    }
    let excl = repo.admin.join("info").join("exclude");
    std::fs::create_dir_all(excl.parent().unwrap())?;
    let mut text = std::fs::read_to_string(&excl).unwrap_or_default();
    let before = text.len();
    for ign in WORKTREE_LOCAL {
        if !text.lines().any(|l| l.trim() == *ign) {
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str(ign);
            text.push('\n');
        }
    }
    if text.len() != before {
        std::fs::write(&excl, text)?;
    }
    // a clone outside an isolated install is shared with the other one: its hooks and config stay as they are
    if crate::isolated::name(dev).is_some() && !repo.admin.starts_with(dev) {
        return Ok(());
    }
    // new branches don't track their base, so the first bare `git push` creates and tracks origin/<branch>
    let rp = crate::gitx::s(&repo.path);
    if !crate::gitx::ok(&["-C", &rp, "config", "push.autoSetupRemote"]) {
        let _ = crate::gitx::ok(&["-C", &rp, "config", "push.autoSetupRemote", "true"]);
    }
    let hooks = repo.admin.join("hooks");
    std::fs::create_dir_all(&hooks)?;
    let strip = crate::paths::asset_in(dev, "hooks/strip-claude-attribution.sh").to_string_lossy().replace('\\', "/");
    install_hook(&hooks.join("commit-msg"), &format!("#!/bin/sh\n# worktree-dev: strip AI attribution lines from commit messages\nexec \"{strip}\" \"$@\"\n"))?;
    install_hook(&hooks.join("pre-push"), &pre_push())?;
    identity_hooks(dev, repo)
}

fn exe() -> String {
    crate::paths::wtd_exe().to_string_lossy().replace('\\', "/")
}

fn pre_push() -> String {
    format!("#!/bin/sh\n# worktree-dev: PR guardrails (blocked push branches) — configure in Settings → Guardrails\nexec \"{}\" guard pre-push \"$@\"\n", exe())
}

/// The hooks that keep git identities apart, there only while identities are configured. A clone shared
/// with another install gets none; its sessions are guarded through their environment instead.
pub fn identity_hooks(dev: &Path, repo: &Repo) -> Result<()> {
    if repo.wsl().is_some() || crate::isolated::name(dev).is_some() && !repo.admin.starts_with(dev) {
        return Ok(());
    }
    let hooks = repo.admin.join("hooks");
    let on = crate::identity::configured(dev);
    if on {
        std::fs::create_dir_all(&hooks)?;
        install_hook(&hooks.join("pre-push"), &pre_push())?;
    }
    for h in crate::identity::guard::HOOKS {
        let p = hooks.join(h);
        if on {
            let exe = crate::identity::session::sh(&exe());
            install_hook(&p, &format!("#!/bin/sh\n# worktree-dev: keeps git identities apart — see `wtd identity`\n[ -x {exe} ] || exit 0\nexec {exe} guard {h} \"$@\"\n"))?;
        } else if std::fs::read_to_string(&p).is_ok_and(|t| t.contains("worktree-dev")) {
            std::fs::remove_file(&p)?;
        }
    }
    Ok(())
}

/// Files every worktree keeps out of git.
pub const WORKTREE_LOCAL: &[&str] =
    &["CLAUDE.md", "pr-notes.md", ".claude-status", ".claude-status.resume", ".claude-status.limit", ".claude-session", ".claude-account", ".codex-session", ".codex-account", ".claude-base", ".claude-board", ".claude-project-item", ".claude-pr-review", ".claude/issue.md", ".claude/skills/", "github-issue-spec.md", ".claude-ticket.md",
      // ours too: the session's plans and previews, and the hooks we merge. info/exclude only hides UNTRACKED files, so a
      // repo that commits its own .claude/settings.json still sees its changes.
      ".claude/plans/", ".claude/previews/", ".claude/reviews/", ".claude/term.log", ".claude/settings.json", ".claude/settings.local.json", ".zed/tasks.json"];

fn install_hook(p: &Path, body: &str) -> Result<()> {
    match std::fs::read_to_string(p) {
        Ok(cur) if !cur.contains("worktree-dev") => return Ok(()), // the user's own hook
        Ok(cur) if cur == body => return executable(p),
        _ => {}
    }
    std::fs::write(p, body)?;
    executable(p)
}

/// Git skips a hook without the executable bit.
pub fn executable(p: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if std::fs::metadata(p)?.permissions().mode() & 0o111 != 0o111 {
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755))?;
        }
    }
    let _ = p;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_origin_url() {
        let t = std::env::temp_dir().join(format!("wtd-repos-{}", std::process::id()));
        std::fs::create_dir_all(&t).unwrap();
        std::fs::write(t.join("config"), "[core]\n\tbare = false\n[remote \"origin\"]\n\turl = git@github.com:o/n.git\n\tfetch = +refs/heads/*:refs/remotes/origin/*\n").unwrap();
        assert_eq!(origin_url(&t), "git@github.com:o/n.git");
        std::fs::remove_dir_all(&t).ok();
    }
}
