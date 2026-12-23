//! What a session's environment gets. Git reads one extra config file (`GIT_CONFIG_*` → `include.path`) that
//! names each repo by its git dir, so the right email and ssh key apply per repo whatever folder the agent works
//! in, unrelated repos (a test's temp repo) see nothing, and no config of yours is written.
//!
//! A clone that runs none of our hooks (shared with another install, `core.hooksPath` set, or a hook of your
//! own in the way) also gets `core.hooksPath` there: a folder of stand-ins that check the identity and then run
//! the repo's own hook with the same arguments, stdin and exit code. Where the repo's hooks are is looked up on every run,
//! so ones installed mid-session count. Hooks whose mere presence changes what git does get a stand-in only
//! when the repo has them.

use std::path::{Path, PathBuf};

use anyhow::{bail, Result};

use super::{classify, guard, home, load, strict, Identity, Target};
use crate::repos::{self, Repo};
use crate::{gitx, isolated, paths, settings, wt};

/// Safe to stand in for when the repo has none.
const PASSIVE: &[&str] = &["applypatch-msg", "pre-applypatch", "post-applypatch", "pre-commit", "pre-merge-commit", "prepare-commit-msg",
    "commit-msg", "post-commit", "pre-rebase", "post-checkout", "post-merge", "pre-push", "post-rewrite"];
/// Only when present.
const ACTIVE: &[&str] = &["reference-transaction", "post-index-change", "push-to-checkout", "pre-auto-gc", "sendemail-validate",
    "pre-receive", "update", "proc-receive", "post-receive", "post-update"];

fn dir(dev: &Path) -> PathBuf {
    paths::state_dir(dev).join("identity")
}

/// Forward slashes: git and its sh read these on Windows too.
fn fwd(p: &Path) -> String {
    let s = gitx::s(p);
    if cfg!(windows) { s.replace('\\', "/") } else { s }
}

fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

pub(crate) fn sh(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

fn write_if_changed(p: &Path, text: &str) -> Result<()> {
    if std::fs::read_to_string(p).is_ok_and(|t| t == text) {
        return Ok(());
    }
    std::fs::create_dir_all(p.parent().unwrap())?;
    let tmp = p.with_extension(format!("tmp{}", std::process::id()));
    std::fs::write(&tmp, text)?;
    Ok(std::fs::rename(&tmp, p)?)
}

/// Is every hook we need in the repo itself, where git looks for it?
pub fn hooked(repo: &Repo, global_hooks: bool) -> bool {
    let read = |p: PathBuf| std::fs::read_to_string(p).unwrap_or_default();
    !global_hooks && !read(repo.admin.join("config")).to_ascii_lowercase().contains("hookspath")
        && guard::HOOKS.iter().chain(&["pre-push"]).all(|h| read(repo.admin.join("hooks").join(h)).contains(&format!("guard {h}")))
}

pub fn global_hooks_path() -> bool {
    gitx::ok(&["config", "--global", "--includes", "core.hooksPath"]) || gitx::ok(&["config", "--system", "--includes", "core.hooksPath"])
}

/// Write the config the sessions include. `current`: a repo whose identity is already known for sure (the
/// others go by the origin URL in their config file, which costs no git process each).
pub fn write(dev: &Path, current: Option<(&str, Option<&Identity>)>) -> Result<()> {
    let d = dir(dev);
    let ids = load(dev)?;
    let mut top = String::from("# written by worktree-dev; see `wtd identity`\n");
    if !ids.is_empty() {
        let global = global_hooks_path();
        for r in repos::all(dev).iter().filter(|r| r.admin.is_dir()) {
            let me = match current {
                Some((slug, i)) if slug == r.slug => i,
                _ => Target::parse(&r.url).and_then(|t| classify(&ids, &t.resolved())),
            };
            let mut text = String::new();
            if let Some(i) = me {
                text += &format!("[user]\n\temail = {}\n", quote(&i.email));
            }
            if let Some(k) = me.and_then(|i| i.ssh_key.as_deref()) {
                text += &format!("[core]\n\tsshCommand = {}\n", quote(&format!("ssh -i {} -o IdentitiesOnly=yes", sh(&fwd(&super::expand(k))))));
            }
            if !hooked(r, global) {
                text += &format!("[core]\n\thooksPath = {}\n", quote(&fwd(&stand_ins(&d.join("hooks").join(&r.slug), &r.admin)?)));
            }
            if text.is_empty() {
                continue;
            }
            let f = d.join(format!("{}.gitconfig", r.slug));
            write_if_changed(&f, &text)?;
            let admin = fwd(&r.admin.canonicalize().unwrap_or_else(|_| r.admin.clone())).trim_start_matches("//?/").to_string();
            let glob: String = admin.chars().flat_map(|c| ['*', '?', '[', '\\'].contains(&c).then_some('\\').into_iter().chain([c])).collect();
            // the repo and its worktrees, not its submodules: those have owners of their own
            for g in [glob.clone(), format!("{glob}/worktrees/*")] {
                top += &format!("[includeIf {}]\n\tpath = {}\n", quote(&format!("gitdir{}:{g}", if cfg!(windows) { "/i" } else { "" })), quote(&fwd(&f)));
            }
        }
    } else if !d.exists() {
        return Ok(());
    }
    write_if_changed(&d.join("session.gitconfig"), &top)
}

fn stand_ins(d: &Path, admin: &Path) -> Result<PathBuf> {
    let own = std::fs::read_dir(admin.join("hooks")).map(|r| r.flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect::<Vec<_>>()).unwrap_or_default();
    let want: Vec<&str> = PASSIVE.iter().copied().chain(ACTIVE.iter().copied().filter(|h| own.iter().any(|o| o == h))).collect();
    for h in &want {
        let p = d.join(h);
        write_if_changed(&p, &stand_in(h, &fwd(d), &fwd(&paths::wtd_exe())))?;
        repos::executable(&p)?;
    }
    for e in std::fs::read_dir(d)?.flatten().filter(|e| !want.contains(&e.file_name().to_string_lossy().as_ref())) {
        let _ = std::fs::remove_file(e.path());
    }
    Ok(d.to_path_buf())
}

fn stand_in(hook: &str, here: &str, exe: &str) -> String {
    let (here, exe) = (sh(here), sh(exe));
    let find = format!("own=$(git config --path --get-all core.hooksPath | grep -vxF {here} | tail -n 1)\n\
        [ -n \"$own\" ] || own=$(git rev-parse --git-common-dir)/hooks\nown=$own/{hook}\n");
    let body = match hook {
        // both read the refs from stdin
        "pre-push" => format!("refs=$(cat)\nfeed() {{ [ -z \"$refs\" ] || printf '%s\\n' \"$refs\" 2>/dev/null; }}\n\
            feed | {exe} guard pre-push \"$@\" || exit $?\n{find}[ -x \"$own\" ] || exit 0\nfeed | \"$own\" \"$@\"\n"),
        h if guard::HOOKS.contains(&h) => format!("{exe} guard {h} \"$@\" || exit $?\n{find}[ -x \"$own\" ] || exit 0\nexec \"$own\" \"$@\"\n"),
        _ => format!("{find}[ -x \"$own\" ] || exit 0\nexec \"$own\" \"$@\"\n"),
    };
    format!("#!/bin/sh\n# worktree-dev: stands in for the repo's own {hook} hook during a session, and runs it\n{body}")
}

/// Whose repo a session is for. Strict refuses an owner no identity has; otherwise it's a warning.
pub fn owner_of(dev: &Path, repo: Option<&Repo>) -> Result<Option<Identity>> {
    let ids = load(dev)?;
    let Some(r) = repo.filter(|_| !ids.is_empty()) else { return Ok(None) };
    let Some(h) = home(&ids, Some(&r.path)) else { return Ok(None) };
    if h.identity.is_none() {
        let (owner, fix) = (h.target.owner(), guard::no_identity_fix(&ids, &h.target.owner()));
        if strict(dev) {
            bail!("{} ({owner}) belongs to no identity, and strict is on. Fix: {fix}", r.slug);
        }
        eprintln!("note: {} ({owner}) belongs to no identity. To say whose it is: {fix}", r.slug);
    }
    Ok(h.identity.cloned())
}

/// The account to start under when nothing was chosen: the identity's, unless this kind of work runs on Codex.
pub fn default_account(dev: &Path, me: Option<&Identity>, key: &str) -> Option<String> {
    let home = paths::home_dir().ok()?;
    let codex = settings::read_roles(&home).get("dev").is_some_and(|r| r.starts_with("codex:"));
    (!codex && wt::read_state(dev, "session-accounts", key).is_none()).then(|| me?.claude_account.clone()).flatten()
}

/// Why `label` is the wrong Claude login for this identity: it has another one, or this one is another's.
pub fn wrong_account(ids: &[Identity], me: &Identity, label: &str) -> Option<String> {
    if label.contains(':') {
        return None; // Codex, or a login inside a distro
    }
    match me.claude_account.as_deref() {
        Some(a) if a == label => None,
        Some(a) => Some(format!("belongs to '{}', whose Claude account is '{a}', but this session would run under '{label}'", me.name)),
        None => ids.iter().find(|i| i.name != me.name && i.claude_account.as_deref() == Some(label))
            .map(|i| format!("belongs to '{}', but the Claude account '{label}' is the one of '{}'", me.name, i.name)),
    }
}

/// A person is asked once per worktree and account; anything else (an agent, a background start) is refused.
pub fn confirm_account(dev: &Path, me: Option<&Identity>, id: &str, key: &str, label: &str, any: bool) -> Result<()> {
    const OK: &str = "identity-ok";
    let Some(me) = me else { return Ok(()) };
    let Some(why) = wrong_account(&load(dev)?, me, label) else { return Ok(()) };
    if any || wt::read_state(dev, OK, key).as_deref() == Some(label) {
        return wt::write_state(dev, OK, key, label);
    }
    use std::io::IsTerminal;
    if std::io::stdin().is_terminal() {
        println!("{id} {why}.");
        if crate::agent::confirm(&format!("Send it to '{label}' anyway?"), false) {
            return wt::write_state(dev, OK, key, label);
        }
    }
    let cmd = id.replacen('/', " ", 1);
    let fix = match &me.claude_account {
        Some(a) => format!("agent {cmd} --account {a}"),
        None => format!("wtd identity set {} --claude-account <name>", me.name),
    };
    bail!("{id} {why}. Fix: {fix}   (or keep '{label}': agent {cmd} --account {label} --any-account)")
}

/// Point this process, and the session it becomes, at the identities. `repo` is the session's own.
pub fn enter(dev: &Path, repo: Option<&Repo>, me: Option<&Identity>) -> Result<()> {
    let ids = load(dev)?;
    if ids.is_empty() {
        return Ok(());
    }
    if let Some(r) = repo {
        repos::identity_hooks(dev, r)?;
    }
    write(dev, repo.map(|r| (r.slug.as_str(), me)))?;
    include(&fwd(&dir(dev).join("session.gitconfig")));
    // these beat every config
    for v in ["GIT_AUTHOR_NAME", "GIT_AUTHOR_EMAIL", "GIT_COMMITTER_NAME", "GIT_COMMITTER_EMAIL"] {
        std::env::remove_var(v);
    }
    let Some(me) = me else { return Ok(()) };
    let explicit = repo.and_then(|r| settings::url_owner(&r.url)).and_then(|o| settings::explicit_gh_dir(dev, o));
    match explicit.or_else(|| me.gh_dir()) {
        Some(d) => std::env::set_var("GH_CONFIG_DIR", d),
        // started from another identity's session: don't inherit its login
        None => {
            let cur = std::env::var_os("GH_CONFIG_DIR").map(PathBuf::from);
            if cur.is_some() && ids.iter().any(|i| i.gh_dir() == cur) {
                std::env::remove_var("GH_CONFIG_DIR");
            }
        }
    }
    if let Some(v) = ["GH_TOKEN", "GITHUB_TOKEN"].into_iter().find(|v| std::env::var_os(v).is_some_and(|x| !x.is_empty())) {
        eprintln!("note: {v} is set, so gh uses that token whatever the identity ('{}')", me.name);
    }
    Ok(())
}

/// Add `include.path=file` to git's environment config, once.
fn include(file: &str) {
    let n: usize = std::env::var("GIT_CONFIG_COUNT").ok().and_then(|v| v.parse().ok()).unwrap_or(0);
    if (0..n).any(|i| std::env::var(format!("GIT_CONFIG_VALUE_{i}")).is_ok_and(|v| v == file)) {
        return;
    }
    std::env::set_var(format!("GIT_CONFIG_KEY_{n}"), "include.path");
    std::env::set_var(format!("GIT_CONFIG_VALUE_{n}"), file);
    std::env::set_var("GIT_CONFIG_COUNT", (n + 1).to_string());
}

/// How a repo is guarded: by hooks of its own, or only inside our sessions.
pub fn reach(dev: &Path, repo: &Repo, global_hooks: bool) -> &'static str {
    if hooked(repo, global_hooks) {
        "always"
    } else if isolated::name(dev).is_some() && !repo.admin.starts_with(dev) {
        "in sessions (shared clone)"
    } else {
        "in sessions"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accounts_follow_the_identity() {
        let mut ids = super::super::tests::two();
        assert!(wrong_account(&ids, &ids[0], "default").is_none(), "no account set anywhere");
        ids[1].claude_account = Some("acme".into());
        assert!(wrong_account(&ids, &ids[0], "acme").unwrap().contains("'work'"));
        assert!(wrong_account(&ids, &ids[0], "default").is_none());
        assert!(wrong_account(&ids, &ids[1], "default").unwrap().contains("'acme'"));
        assert!(wrong_account(&ids, &ids[1], "acme").is_none() && wrong_account(&ids, &ids[1], "codex:x").is_none());
    }

    #[test]
    fn quoting() {
        assert_eq!(quote(r#"a\b "c""#), r#""a\\b \"c\"""#);
        assert_eq!(sh("it's"), r"'it'\''s'");
    }

    /// The stand-ins against a real git: the guard first, then the repo's own hook as git would run it.
    #[cfg(unix)]
    #[test]
    fn stand_ins_run_the_repos_own_hooks() {
        let t = std::env::temp_dir().join(format!("wtd stand-ins {}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        let (repo, dir, log) = (t.join("repo"), t.join("in"), t.join("log"));
        let (r, l) = (gitx::s(&repo), sh(&gitx::s(&log)));
        let script = |p: PathBuf, body: String| {
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
            repos::executable(&p).unwrap();
        };
        gitx::run(&["init", "-q", "-b", "main", &r]).unwrap();
        gitx::run(&["init", "-q", "--bare", &gitx::s(&t.join("up"))]).unwrap();
        let exe = t.join("wtd");
        script(exe.clone(), format!("echo \"guard $2 $#\" >> {l}; [ \"$2\" != pre-push ] || cat >> {l}; [ ! -f {l}.no ]"));
        for h in PASSIVE {
            script(dir.join(h), stand_in(h, &fwd(&dir), &fwd(&exe)).replacen("#!/bin/sh\n", "", 1));
        }
        script(repo.join(".git/hooks/pre-push"), format!("echo \"own $# $1\" >> {l}; cat >> {l}"));
        script(repo.join(".git/hooks/commit-msg"), format!("echo \"own $(cat \"$1\")\" >> {l}; [ ! -f {l}.own ]"));
        let hooks = format!("core.hooksPath={}", fwd(&dir));
        let g = |a: &[&str]| gitx::ok(&[&["-C", &r, "-c", &hooks, "-c", "user.name=t", "-c", "user.email=t@t.test"], a].concat());
        let took = || { let s = std::fs::read_to_string(&log).unwrap_or_default(); let _ = std::fs::remove_file(&log); s };
        let commit = ["commit", "-q", "--allow-empty", "-m", "a  b"];

        assert!(g(&commit));
        assert_eq!(took(), "guard prepare-commit-msg 4\nown a  b\n");
        std::fs::write(t.join("log.own"), "").unwrap();
        assert!(!g(&commit), "the repo's own refusal stands");
        took();
        std::fs::write(t.join("log.no"), "").unwrap();
        assert!(!g(&["push", "-q", "../up", "main"]), "the guard's refusal stands");
        assert!(!took().contains("own"));
        std::fs::remove_file(t.join("log.no")).unwrap();
        assert!(g(&["push", "-q", "../up", "main", "main:refs/heads/b"]));
        let log = took();
        let (guard, own) = log.split_once("own 2 ../up\n").unwrap();
        assert_eq!(guard.strip_prefix("guard pre-push 4\n").unwrap(), own, "both read every ref");
        assert_eq!(own.lines().count(), 2);
        std::fs::remove_dir_all(&t).ok();
    }
}
