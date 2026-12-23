//! Git identities that must not mix (say personal and work) on one computer. `.wtd/config.json`:
//!
//! ```json
//! "identities": [{ "name": "personal", "email": "me@home.example", "owners": ["my-login", "bitbucket.org/my-team"],
//!                  "sshKey": "~/.ssh/home", "ghConfigDir": "~/.config/gh-home", "claudeAccount": "home" }],
//! "identityStrict": false
//! ```
//!
//! An owner is `[host/]owner[/repo]` or a host alone; the most specific match wins, case ignored. The last three
//! keys are optional, and `ghConfigDirs` / `reviewAccounts` win over them. Nothing here acts until an identity exists.
//!
//! - [`guard`]: what the git hooks refuse (commit, rebase, am, push)
//! - [`session`]: what a session's environment gets, and the hooks of clones we must not write to
//! - [`check`]: `wtd identity check` and `detect`

pub mod check;
pub mod guard;
pub mod session;

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::{gitx, paths, settings};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Identity {
    pub name: String,
    pub email: String,
    #[serde(default)]
    pub owners: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gh_config_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude_account: Option<String>,
}

impl Identity {
    /// Its email, or GitHub's private address of a login it owns.
    pub fn owns_email(&self, email: &str) -> bool {
        let e = email.to_ascii_lowercase();
        let noreply = e.strip_suffix("@users.noreply.github.com").map(|l| l.split_once('+').map_or(l, |(_, l)| l));
        e.eq_ignore_ascii_case(self.email.trim())
            || noreply.is_some_and(|l| self.owners.iter().any(|o| Owner::parse(o).covers(&Target { host: "github.com".into(), path: vec![l.into()] }) > Some(1)))
    }

    pub fn gh_dir(&self) -> Option<PathBuf> {
        self.gh_config_dir.as_deref().filter(|d| !d.is_empty()).map(expand)
    }
}

/// `~/x` → the home folder's `x`.
pub(crate) fn expand(p: &str) -> PathBuf {
    match (p.strip_prefix("~/"), paths::home_dir()) {
        (Some(r), Ok(h)) => h.join(r),
        _ => paths::normalize(p),
    }
}

// --- which identity a remote belongs to ---------------------------------------------------------------

/// Where a git URL points, lower-cased: `git@github.com:Me/x.git` → github.com, [me, x].
#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    pub host: String,
    pub path: Vec<String>,
}

impl Target {
    /// None: not on a server (a folder, `(local)`, `file://`).
    pub fn parse(url: &str) -> Option<Target> {
        let url = url.trim();
        let (authority, path) = match url.split_once("://") {
            Some((scheme, _)) if scheme.eq_ignore_ascii_case("file") => return None,
            Some((_, rest)) => rest.split_once('/').unwrap_or((rest, "")),
            None => url.split_once(':').filter(|(h, _)| !h.contains(['/', '\\']))?,
        };
        let host = authority.rsplit('@').next().unwrap_or(authority);
        let host = host.split_once(':').map_or(host, |(h, _)| h).to_ascii_lowercase();
        if host.len() < 2 {
            return None; // C:\repos\x
        }
        let host = match host.as_str() {
            "ssh.github.com" | "www.github.com" => "github.com".into(),
            "altssh.bitbucket.org" => "bitbucket.org".into(),
            _ => host,
        };
        let path = path.trim_matches('/').to_ascii_lowercase();
        let path = path.strip_suffix(".git").unwrap_or(&path);
        Some(Target { host, path: path.split('/').filter(|s| !s.is_empty()).map(String::from).collect() })
    }

    /// An ssh host alias (`git@github-work:…`) → the server it stands for.
    fn resolved(mut self) -> Target {
        if !self.host.contains('.') && !self.host.starts_with('-') {
            let mut c = std::process::Command::new("ssh");
            c.args(["-G", &self.host]).stdin(std::process::Stdio::null());
            if let Ok(o) = crate::sys::no_window(&mut c).output() {
                if let Some(h) = String::from_utf8_lossy(&o.stdout).lines().find_map(|l| l.strip_prefix("hostname ")) {
                    self.host = h.trim().to_ascii_lowercase();
                }
            }
        }
        self
    }

    /// `host/owner`. Built from the parsed parts, so a token in the URL is never printed.
    pub fn owner(&self) -> String {
        match self.path.as_slice() {
            [o, _, ..] => format!("{}/{o}", self.host),
            _ => self.host.clone(),
        }
    }
}

#[derive(Debug, PartialEq)]
struct Owner {
    host: Option<String>,
    path: Vec<String>,
}

impl Owner {
    fn parse(s: &str) -> Owner {
        if s.contains("://") || s.contains('@') {
            if let Some(t) = Target::parse(s) {
                return Owner { host: Some(t.host), path: t.path };
            }
        }
        let mut path: Vec<String> = s.trim().to_ascii_lowercase().split('/').map(str::trim).filter(|p| !p.is_empty()).map(String::from).collect();
        let host = path.first().is_some_and(|h| h.contains('.')).then(|| path.remove(0));
        Owner { host, path }
    }

    /// How closely this names the target: longer paths first, then a named host.
    fn covers(&self, t: &Target) -> Option<usize> {
        let hit = self.host.as_ref().is_none_or(|h| *h == t.host) && t.path.starts_with(&self.path) && (self.host.is_some() || !self.path.is_empty());
        hit.then_some(self.path.len() * 2 + usize::from(self.host.is_some()))
    }
}

pub fn classify<'a>(ids: &'a [Identity], t: &Target) -> Option<&'a Identity> {
    ids.iter().filter_map(|i| Some((i.owners.iter().filter_map(|o| Owner::parse(o).covers(t)).max()?, i)))
        .max_by_key(|(n, _)| *n).map(|(_, i)| i)
}

/// The identity, other than `mine`, that an email belongs to.
fn foreign<'a>(ids: &'a [Identity], mine: &Identity, email: &str) -> Option<&'a Identity> {
    if mine.owns_email(email) {
        return None;
    }
    ids.iter().find(|i| i.name != mine.name && i.owns_email(email))
}

fn git(dir: Option<&Path>, args: &[&str]) -> Option<String> {
    let d = dir.map(gitx::s);
    let mut a: Vec<&str> = d.iter().flat_map(|d| ["-C", d.as_str()]).collect();
    a.extend_from_slice(args);
    gitx::out(&a).ok().filter(|s| !s.is_empty())
}

/// Where a remote really goes (after `pushurl` and `insteadOf`), or, when that is a folder on this
/// computer, what its configured URL says.
fn remote_target(dir: Option<&Path>, remote: &str, push: bool) -> Option<Target> {
    let mut args = vec!["remote", "get-url"];
    args.extend(push.then_some("--push"));
    args.push(remote);
    let real = git(dir, &args).and_then(|u| Target::parse(u.lines().next()?));
    let raw = |k: &str| git(dir, &["config", "--get-all", &format!("remote.{remote}.{k}")]).and_then(|u| Target::parse(u.lines().next()?));
    real.or_else(|| push.then(|| raw("pushurl")).flatten()).or_else(|| raw("url")).map(Target::resolved)
}

/// The remote that says whose repo this is, where it points, and the identity that owns it.
pub struct Home<'a> {
    pub remote: String,
    pub target: Target,
    pub identity: Option<&'a Identity>,
}

/// `origin`, or the only remote, or several that agree. None: the repo has no remote on a server.
pub fn home<'a>(ids: &'a [Identity], dir: Option<&Path>) -> Option<Home<'a>> {
    let names = git(dir, &["remote"])?;
    let names: Vec<&str> = names.lines().collect();
    let of = |n: &str| {
        let fetch = remote_target(dir, n, false);
        let known = fetch.as_ref().and_then(|t| classify(ids, t));
        // cloned from somewhere unknown but pushed to one of ours: ours
        let push = if known.is_none() { remote_target(dir, n, true) } else { None };
        let (target, identity) = match push.as_ref().and_then(|t| classify(ids, t)) {
            Some(i) => (push?, Some(i)),
            None => (fetch.or(push)?, known),
        };
        Some(Home { remote: n.to_string(), target, identity })
    };
    if names.contains(&"origin") {
        return of("origin");
    }
    let mut all: Vec<Home> = names.iter().filter_map(|n| of(n)).collect();
    let agree = all.windows(2).all(|w| w[0].identity.map(|i| &i.name) == w[1].identity.map(|i| &i.name));
    (agree && !all.is_empty()).then(|| all.remove(0))
}

/// The email git would write now (`GIT_AUTHOR_IDENT` / `GIT_COMMITTER_IDENT`).
fn ident(dir: Option<&Path>, var: &str) -> Option<String> {
    let v = git(dir, &["var", var])?;
    Some(v.rsplit_once('<')?.1.split_once('>')?.0.to_string())
}

// --- config -------------------------------------------------------------------------------------------

/// The configured identities. An error when they are there but unreadable: a typo must not switch the
/// guard off without a word.
pub fn load(dev: &Path) -> Result<Vec<Identity>> {
    let text = std::fs::read_to_string(dev.join(".wtd").join("config.json")).unwrap_or_default();
    if !text.contains("\"identities\"") {
        return Ok(vec![]);
    }
    let bad = || format!("the identities in {} can't be read; fix the file", dev.join(".wtd").join("config.json").display());
    let cfg: Value = serde_json::from_str(&text).with_context(bad)?;
    let ids: Vec<Identity> = match cfg.get("identities") {
        None | Some(Value::Null) => vec![],
        Some(v) => serde_json::from_value(v.clone()).with_context(bad)?,
    };
    if let Some(i) = ids.iter().find(|i| i.name.is_empty() || !i.email.contains('@')) {
        bail!("identity '{}' has no name or email; {}", i.name, bad());
    }
    Ok(ids)
}

/// Whether to guard at all; unreadable identities count, so the hooks stay and say so.
pub fn configured(dev: &Path) -> bool {
    load(dev).map_or(true, |i| !i.is_empty())
}

pub fn strict(dev: &Path) -> bool {
    settings::load_config(dev).get("identityStrict").and_then(Value::as_bool).unwrap_or(false)
}

/// The identity owning a remote URL as written in the config.
pub fn of_url(dev: &Path, url: &str) -> Option<Identity> {
    let ids = load(dev).ok()?;
    classify(&ids, &Target::parse(url)?.resolved()).cloned()
}

fn validate(ids: &[Identity], i: &Identity) -> Result<()> {
    if !settings::valid_name(&i.name) {
        bail!("an identity's name is letters, digits, - or _ (got '{}')", i.name);
    }
    if !i.email.contains('@') || i.email.contains(char::is_whitespace) || i.email.contains(['<', '>']) {
        bail!("'{}' isn't an email address; pass --email you@example.com", i.email);
    }
    for o in &i.owners {
        let p = Owner::parse(o);
        if p.host.is_none() && p.path.is_empty() {
            bail!("'{o}' isn't an owner; use a login (my-login), host/owner (bitbucket.org/team) or a host");
        }
        if let Some(x) = ids.iter().find(|x| x.name != i.name && x.owners.iter().any(|y| Owner::parse(y) == p)) {
            bail!("'{o}' already belongs to '{}'; take it off there first: wtd identity set {} --owners \"{}\"", x.name, x.name,
                x.owners.iter().filter(|y| Owner::parse(y) != p).cloned().collect::<Vec<_>>().join(", "));
        }
    }
    if let Some(x) = ids.iter().find(|x| x.name != i.name && x.email.eq_ignore_ascii_case(&i.email)) {
        bail!("'{}' already uses {}; two identities with one email can't be told apart", x.name, i.email);
    }
    if let Some(k) = i.ssh_key.as_deref().filter(|k| !expand(k).is_file()) {
        bail!("no ssh key at {k}");
    }
    if let Some(a) = i.claude_account.as_deref().filter(|a| *a != "default") {
        if !paths::home_dir()?.join(".claude-accounts").join(a).is_dir() {
            bail!("no Claude account '{a}' (add it with: wtd account add claude {a})");
        }
    }
    Ok(())
}

fn save(dev: &Path, ids: &[Identity]) -> Result<()> {
    // never over a file that doesn't parse: its other settings would go
    let p = dev.join(".wtd").join("config.json");
    if let Ok(t) = std::fs::read_to_string(&p) {
        serde_json::from_str::<Value>(&t).with_context(|| format!("{} isn't valid JSON; fix it first", p.display()))?;
    }
    settings::update_config(dev, |c| {
        c["identities"] = json!(ids);
        if ids.is_empty() {
            c.as_object_mut().map(|o| o.shift_remove("identities"));
        }
    })?;
    apply(dev)
}

/// Put the identities into effect everywhere: hooks in the repos that are ours to change, and the git
/// settings that open sessions read.
pub fn apply(dev: &Path) -> Result<()> {
    for r in crate::repos::all(dev).iter().filter(|r| r.admin.is_dir()) {
        if let Err(e) = crate::repos::identity_hooks(dev, r) {
            eprintln!("warning: git hooks for '{}': {e:#}", r.slug);
        }
    }
    session::write(dev, None)
}

fn upsert(ids: &mut Vec<Identity>, i: Identity) -> Result<()> {
    validate(ids, &i)?;
    match ids.iter_mut().find(|x| x.name == i.name) {
        Some(x) => *x = i,
        None => ids.push(i),
    }
    Ok(())
}

fn split(list: &str) -> impl Iterator<Item = String> + '_ {
    list.split([',', ' ', '\n']).map(str::trim).filter(|s| !s.is_empty()).map(String::from)
}

fn set(dev: &Path, name: &str, flags: &[&str]) -> Result<()> {
    let mut ids = load(dev)?;
    let mut i = ids.iter().find(|i| i.name == name).cloned().unwrap_or(Identity { name: name.into(), ..Default::default() });
    for f in flags.chunks(2) {
        let [k, v] = f else { bail!("{} needs a value", f[0]) };
        let opt = || Some(v.trim().to_string()).filter(|s| !s.is_empty());
        match *k {
            "--email" => i.email = v.trim().into(),
            "--owner" => {
                for o in split(v) {
                    if !i.owners.iter().any(|x| Owner::parse(x) == Owner::parse(&o)) {
                        i.owners.push(o);
                    }
                }
            }
            "--owners" => i.owners = split(v).collect(),
            "--ssh-key" => i.ssh_key = opt(),
            "--gh-config-dir" => i.gh_config_dir = opt(),
            "--claude-account" => i.claude_account = opt(),
            _ => bail!("unknown option '{k}'\n{USAGE}"),
        }
    }
    upsert(&mut ids, i)?;
    save(dev, &ids)
}

const USAGE: &str = "usage: wtd identity ls
       wtd identity set <name> --email <email> --owner <owner>… [--owners <a,b>] [--ssh-key <file>] [--gh-config-dir <dir>] [--claude-account <name>]
           --owner adds, --owners replaces the list; an empty value clears an optional setting
       wtd identity rm <name>
       wtd identity check [<slug>[/<name>]]     what each repo would commit and push as; exit 1 on any problem
       wtd identity detect [--apply]            propose identities from your git and gh setup
       wtd identity strict on|off               refuse (not only warn about) repos of an owner no identity has
       wtd identity apply                       reinstall the git hooks in every repo";

pub fn main(args: &[String]) -> Result<i32> {
    let dev = paths::dev_root()?;
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    let person = settings::human(&a);
    let a: Vec<&str> = a.into_iter().filter(|x| *x != "--json").collect();
    let done = |what: String| if person { println!("{what}"); Ok(0) } else { settings::out(json!({ "ok": true })) };
    match a.as_slice() {
        [] | ["ls"] => {
            let ids = load(&dev)?;
            if !person {
                return settings::out(json!({ "identities": ids, "strict": strict(&dev) }));
            }
            settings::table(&["identity", "email", "owners", "ssh key", "gh login", "claude account"], ids.into_iter()
                .map(|i| vec![i.name, i.email, i.owners.join(", "), i.ssh_key.unwrap_or_default(), i.gh_config_dir.unwrap_or_default(), i.claude_account.unwrap_or_default()]).collect())
        }
        ["set", name, flags @ ..] if !flags.is_empty() && !name.starts_with('-') => {
            set(&dev, name, flags)?;
            done(format!("saved '{name}'. See where every repo stands: wtd identity check"))
        }
        ["rm", name] => {
            let mut ids = load(&dev)?;
            let n = ids.len();
            ids.retain(|i| i.name != *name);
            if ids.len() == n {
                bail!("no identity '{name}'");
            }
            save(&dev, &ids)?;
            done(format!("removed '{name}'{}", if ids.is_empty() { "; nothing is guarded any more" } else { "" }))
        }
        ["strict", v @ ("on" | "off")] => {
            load(&dev)?;
            settings::update_config(&dev, |c| c["identityStrict"] = json!(*v == "on"))?;
            done(format!("strict is {v}"))
        }
        ["apply"] => {
            apply(&dev)?;
            done("git hooks are up to date".into())
        }
        ["check"] => check::main(&dev, None, person),
        ["check", id] if !id.starts_with('-') => check::main(&dev, Some(id), person),
        ["detect"] => check::detect_main(&dev, false, person),
        ["detect", "--apply"] => check::detect_main(&dev, true, person),
        _ => bail!("{USAGE}"),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn two() -> Vec<Identity> {
        let i = |n: &str, e: &str, o: &[&str]| Identity { name: n.into(), email: e.into(), owners: o.iter().map(|s| s.to_string()).collect(), ..Default::default() };
        vec![i("personal", "me@home.test", &["Me", "bitbucket.org/shared"]), i("work", "dev@acme.test", &["github.com/acme", "gitlab.com/shared", "git.acme.test", "me/for-acme"])]
    }

    #[test]
    fn urls() {
        let t = |u: &str| Target::parse(u).map(|t| format!("{} {}", t.host, t.path.join("/")));
        assert_eq!(t("git@github.com:Me/X.git").as_deref(), Some("github.com me/x"));
        assert_eq!(t("https://user:tok@GitHub.com/Me/x/").as_deref(), Some("github.com me/x"));
        assert_eq!(t("ssh://git@ssh.github.com:443/me/x.git").as_deref(), Some("github.com me/x"));
        assert_eq!(t("gitlab.com:a/b/c").as_deref(), Some("gitlab.com a/b/c"));
        for local in ["", "(local)", "/srv/git/x", "../x/y", "./a:b", "file:///srv/x", r"C:\src\x", "C:/src/x"] {
            assert_eq!(t(local), None, "{local}");
        }
        assert_eq!(Target::parse("https://u:secret@h.test/o/r").unwrap().owner(), "h.test/o");
    }

    #[test]
    fn owners_match_by_host_and_closest_first() {
        let ids = two();
        let who = |u: &str| classify(&ids, &Target::parse(u).unwrap()).map(|i| i.name.as_str());
        assert_eq!(who("git@github.com:ME/x.git"), Some("personal"));
        assert_eq!(who("https://gitlab.com/me/x"), Some("personal"), "no host: any host");
        assert_eq!(who("git@bitbucket.org:shared/x.git"), Some("personal"));
        assert_eq!(who("git@gitlab.com:shared/x.git"), Some("work"));
        assert_eq!(who("git@github.com:shared/x.git"), None);
        assert_eq!(who("https://git.acme.test/any/x"), Some("work"), "a whole host");
        assert_eq!(who("git@github.com:me/for-acme.git"), Some("work"), "one repo of an owner");
        assert_eq!(who("git@github.com:mean/x.git"), None);
    }

    #[test]
    fn emails() {
        let ids = two();
        assert!(ids[0].owns_email("ME@Home.test"));
        assert!(ids[0].owns_email("123+me@users.noreply.github.com") && ids[0].owns_email("me@users.noreply.github.com"));
        assert!(!ids[0].owns_email("123+other@users.noreply.github.com"));
        assert_eq!(foreign(&ids, &ids[1], "me@home.test").map(|i| i.name.as_str()), Some("personal"));
        assert!(foreign(&ids, &ids[1], "someone@else.test").is_none() && foreign(&ids, &ids[1], "dev@acme.test").is_none());
    }

    #[test]
    fn rejects_overlaps_and_reads_strictly() {
        let mut ids = two();
        let mut x = Identity { name: "x".into(), email: "x@x.test".into(), owners: vec!["https://github.com/Acme".into()], ..Default::default() };
        assert!(upsert(&mut ids, x.clone()).unwrap_err().to_string().contains("already belongs to 'work'"));
        x.owners = vec![];
        x.email = "Me@home.test".into();
        assert!(upsert(&mut ids, x).is_err(), "one email, two identities");

        let t = std::env::temp_dir().join(format!("wtd-ident-{}", std::process::id()));
        std::fs::create_dir_all(t.join(".wtd")).unwrap();
        assert!(load(&t).unwrap().is_empty());
        std::fs::write(t.join(".wtd/config.json"), "{ \"repos\": {} ").unwrap();
        assert!(!configured(&t), "a broken file without identities is not ours to report");
        std::fs::write(t.join(".wtd/config.json"), "{ \"identities\": [ ").unwrap();
        assert!(load(&t).is_err() && configured(&t));
        std::fs::write(t.join(".wtd/config.json"), "{ \"identities\": [{ \"name\": \"a\" }] }").unwrap();
        assert!(load(&t).is_err());
        std::fs::remove_dir_all(&t).ok();
    }
}
