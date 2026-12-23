//! `wtd identity check` (where every repo stands) and `detect` (identities proposed from the git and gh
//! setup already on this computer). Both only read; `detect --apply` saves what it printed.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{bail, Result};
use serde::Serialize;
use serde_json::json;

use super::{classify, git, home, ident, load, session, strict, upsert, Identity, Target};
use crate::repos::{self, Repo};
use crate::{gitx, paths, settings, wt};

#[derive(Serialize)]
struct Row {
    id: String,
    owner: String,
    identity: Option<String>,
    /// what git would commit as in this environment
    email: String,
    gh: String,
    claude: String,
    guarded: &'static str,
    problems: Vec<String>,
}

pub fn main(dev: &Path, only: Option<&str>, person: bool) -> Result<i32> {
    let ids = load(dev)?;
    if ids.is_empty() {
        if person {
            println!("no identities configured, so nothing is checked. Start with: wtd identity detect");
            return Ok(0);
        }
        return settings::out(json!({ "ok": true, "rows": [] }));
    }
    let mut all: Vec<(Repo, Option<String>)> = vec![];
    match only.map(|o| o.split_once('/').map_or((o, None), |(s, n)| (s, Some(n)))) {
        Some((slug, None)) => all.push((repos::require(dev, slug)?, None)),
        Some((slug, Some(name))) => all.push((repos::require(dev, slug)?, Some(wt::resolve_name(dev, slug, name)?))),
        None => all.extend(repos::all(dev).into_iter().filter(|r| r.path.is_dir()).map(|r| (r, None))),
    }
    let global = session::global_hooks_path();
    let rows: Vec<Row> = all.iter().map(|(r, name)| row(dev, &ids, r, name.as_deref(), global)).collect();
    let ok = rows.iter().all(|r| r.problems.is_empty());
    if !person {
        settings::out(json!({ "ok": ok, "rows": rows }))?;
        return Ok(i32::from(!ok));
    }
    settings::table(&["repo", "owner", "identity", "commits as", "gh login", "claude account", "guarded"], rows.iter()
        .map(|r| vec![r.id.clone(), r.owner.clone(), r.identity.clone().unwrap_or_default(), r.email.clone(), r.gh.clone(), r.claude.clone(), r.guarded.into()]).collect())?;
    for r in &rows {
        for p in &r.problems {
            println!("✗ {}: {p}", r.id);
        }
    }
    if ok {
        println!("all good");
    }
    Ok(i32::from(!ok))
}

fn row(dev: &Path, ids: &[Identity], r: &Repo, name: Option<&str>, global: bool) -> Row {
    let dir = name.map(|n| paths::worktree_path(dev, &format!("{}/{n}", r.slug))).unwrap_or_else(|| r.path.clone());
    let h = home(ids, Some(&dir));
    let me = h.as_ref().and_then(|h| h.identity);
    let owner = h.as_ref().map(|h| h.target.owner());
    let mut problems = vec![];
    let email = ident(Some(&dir), "GIT_COMMITTER_IDENT").unwrap_or_default();
    let explicit = settings::url_owner(&r.url).and_then(|o| settings::explicit_gh_dir(dev, o));
    let gh_dir = explicit.or_else(|| me.and_then(Identity::gh_dir));
    if let (None, Some(o)) = (me, &owner) {
        problems.push(format!("{o} belongs to no identity{}. Fix: {}", if strict(dev) { " (strict: sessions and pushes are refused)" } else { "" }, super::guard::no_identity_fix(ids, o)));
    }
    if let Some(me) = me {
        let at = session::sh(&gitx::s(&dir));
        let author = ident(Some(&dir), "GIT_AUTHOR_IDENT").unwrap_or_default();
        if let Some(e) = [&email, &author].into_iter().find(|e| !me.owns_email(e)) {
            let have = if e.is_empty() { "has no email to commit with".to_string() } else { format!("would commit as {e}") };
            problems.push(format!("git {have}, not {} ('{}'). Fix: git -C {at} config user.email {}", me.email, me.name, me.email));
        }
        if let Some(d) = gh_dir.as_ref().filter(|d| login(d).is_none()) {
            problems.push(format!("gh isn't logged in for '{}'. Fix: GH_CONFIG_DIR={} gh auth login", me.name, session::sh(&gitx::s(d))));
        }
        if let Some(t) = git(Some(&dir), &["remote", "get-url", "--push", &h.as_ref().unwrap().remote]).and_then(|u| Target::parse(&u)).map(Target::resolved) {
            if let Some(o) = classify(ids, &t).filter(|o| o.name != me.name) {
                let hr = &h.as_ref().unwrap().remote;
                problems.push(format!("{hr} pushes to {}, which belongs to '{}'. Fix: git -C {at} config --unset-all remote.{hr}.pushurl", t.owner(), o.name));
            }
        }
        for (id, label) in sessions(dev, &r.slug, name) {
            if let Some(why) = session::wrong_account(ids, me, &label) {
                let to = me.claude_account.as_deref().unwrap_or("default");
                problems.push(format!("the session {id} {}. Fix: agent {} --account {to}", why.replace("this session would run", "it runs"), id.replacen('/', " ", 1)));
            }
        }
    }
    Row {
        id: name.map(|n| format!("{}/{n}", r.slug)).unwrap_or_else(|| r.slug.clone()),
        owner: owner.unwrap_or_else(|| "(no remote)".into()),
        identity: me.map(|i| i.name.clone()),
        email,
        gh: match (&gh_dir, me) {
            (Some(d), _) => format!("{} ({})", login(d).unwrap_or_else(|| "not logged in".into()), d.file_name().unwrap_or_default().to_string_lossy()),
            (None, Some(_)) => "default".into(),
            _ => String::new(),
        },
        claude: me.map(|m| m.claude_account.clone().unwrap_or_else(|| "any".into())).unwrap_or_default(),
        guarded: session::reach(dev, r, global),
        problems,
    }
}

/// Worktrees of a repo that have an account bound: (id, account).
fn sessions(dev: &Path, slug: &str, only: Option<&str>) -> Vec<(String, String)> {
    crate::daemon::scan::scan(dev).into_iter().filter(|w| w.slug == slug && only.is_none_or(|n| w.id == format!("{slug}/{n}")))
        .filter_map(|w| {
            let name = w.id.split_once('/')?.1;
            let label = wt::read_state(dev, "session-accounts", &wt::session_key(&wt::session_name(slug, name)))?;
            Some((w.id.clone(), label))
        }).collect()
}

/// The login in a gh config dir (its tokens are not read into anything).
fn login(dir: &Path) -> Option<String> {
    let t = std::fs::read_to_string(dir.join("hosts.yml")).ok()?;
    t.lines().find_map(|l| l.trim().strip_prefix("user:").map(|u| u.trim().to_string())).filter(|u| !u.is_empty())
}

// --- detect -------------------------------------------------------------------------------------------

#[derive(Default)]
struct Found {
    ids: Vec<Identity>,
    notes: Vec<String>,
}

/// A short name from the config file (`~/.gitconfig-work` → work), else the email's domain.
fn name_for(file: Option<&Path>, email: &str) -> String {
    let file = file.and_then(|f| f.file_name()).map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    let word = file.split(['.', '-', '_']).rfind(|w| !matches!(*w, "" | "gitconfig" | "git" | "config" | "inc" | "conf" | "gitinclude")).map(String::from);
    word.filter(|w| settings::valid_name(w)).unwrap_or_else(|| {
        let domain = email.rsplit('@').next().unwrap_or("");
        let d = domain.split('.').rev().nth(1).unwrap_or(domain).to_lowercase();
        if matches!(d.as_str(), "gmail" | "outlook" | "hotmail" | "icloud" | "yahoo" | "proton" | "protonmail" | "github") || !settings::valid_name(&d) { "personal".into() } else { d }
    })
}

/// `ssh -i <key> …` → the key.
fn key_of(ssh_command: &str) -> Option<String> {
    let mut w = ssh_command.split_whitespace();
    w.find(|x| *x == "-i")?;
    w.next().map(|k| k.trim_matches(['"', '\'']).to_string()).filter(|k| super::expand(k).is_file())
}

fn detect(dev: &Path) -> Result<Found> {
    let mut f = Found { ids: load(dev)?, notes: vec![] };
    let have: Vec<String> = f.ids.iter().map(|i| i.name.clone()).collect();
    let mut add = |email: &str, file: Option<&Path>, notes: &mut Vec<String>| {
        if !email.contains('@') || f.ids.iter().any(|i| i.email.eq_ignore_ascii_case(email)) {
            return;
        }
        let name = name_for(file, email);
        if f.ids.iter().any(|i| i.name == name) {
            notes.push(format!("{email} would also be called '{name}'; add it yourself: wtd identity set <name> --email {email}"));
            return;
        }
        f.ids.push(Identity { name, email: email.into(), ..Default::default() });
    };
    // the files includeIf pulls in, by condition
    let inc = git(None, &["config", "--global", "--includes", "--get-regexp", r"^includeif\..*\.path$"]).unwrap_or_default();
    let mut files: Vec<(String, PathBuf)> = vec![];
    for l in inc.lines() {
        // the condition may hold spaces; the key ends in `.path `
        let Some((cond, path)) = l.split_once(".path ") else { continue };
        let p = super::expand(path);
        files.push((cond["includeif.".len()..].to_string(), if p.is_absolute() { p } else { paths::home_dir()?.join(p) }));
    }
    let get = |p: &Path, k: &str| git(None, &["config", "-f", &gitx::s(p), "--includes", k]);
    for (_, p) in &files {
        if let Some(e) = get(p, "user.email") {
            add(&e, Some(p), &mut f.notes);
        }
    }
    if let Some(e) = git(None, &["config", "--global", "user.email"]) {
        add(&e, None, &mut f.notes);
    }

    // owners: conditions that name a remote, then each repo's owner under the email it commits with
    let mut owners: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (cond, p) in &files {
        let url = cond.strip_prefix("hasconfig:remote.*.url:").and_then(|u| Target::parse(u.trim_end_matches(['*', '/'])));
        if let (Some(t), Some(e)) = (url, get(p, "user.email")) {
            if let Some(o) = t.path.first().filter(|o| !o.contains('*')) {
                owners.entry(format!("{}/{o}", t.host)).or_default().push(e.to_lowercase());
            }
        }
    }
    for r in repos::all(dev).iter().filter(|r| r.path.is_dir()) {
        let Some(h) = home(&f.ids, Some(&r.path)).filter(|h| h.target.path.len() > 1) else { continue };
        if let Some(e) = git(Some(&r.path), &["config", "user.email"]) {
            owners.entry(h.target.owner()).or_default().push(e.to_lowercase());
        }
    }
    let before = f.ids.clone();
    for (owner, mut emails) in owners {
        emails.sort();
        emails.dedup();
        if Target::parse(&format!("https://{owner}/x")).is_some_and(|t| classify(&before, &t).is_some()) {
            continue; // already someone's
        }
        match (emails.as_slice(), f.ids.iter_mut().find(|i| i.email.eq_ignore_ascii_case(&emails[0]))) {
            ([_], Some(i)) => i.owners.push(owner),
            ([e], None) => f.notes.push(format!("{owner}: its repos commit as {e}, which is no identity's")),
            _ => f.notes.push(format!("{owner}: its repos commit as {}; decide whose it is: wtd identity set <name> --owner {owner}", emails.join(" and "))),
        }
    }

    // logins and accounts, only where they clearly match
    let cfg = settings::load_config(dev);
    for (_, p) in &files {
        let (Some(e), Some(k)) = (get(p, "user.email"), get(p, "core.sshCommand").and_then(|c| key_of(&c))) else { continue };
        if let Some(i) = f.ids.iter_mut().find(|i| i.email.eq_ignore_ascii_case(&e) && i.ssh_key.is_none()) {
            i.ssh_key = Some(k);
        }
    }
    for d in gh_dirs() {
        let Some(user) = login(&d) else { continue };
        let base = d.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
        let is = |i: &Identity| Target::parse(&format!("https://github.com/{user}/x")).is_some_and(|t| classify(std::slice::from_ref(i), &t).is_some()) || base == format!("gh-{}", i.name.to_lowercase());
        match f.ids.iter_mut().find(|i| is(i)) {
            Some(i) if i.gh_config_dir.is_none() => i.gh_config_dir = Some(tilde(&d)),
            Some(_) => {}
            None if !base.starts_with("gh-") => {} // gh's default login, used when an identity names none
            None => f.notes.push(format!("gh login '{user}' ({}) matches no identity: wtd identity set <name> --gh-config-dir {}", d.display(), session::sh(&gitx::s(&d)))),
        }
    }
    for (owner, acct) in cfg.get("reviewAccounts").and_then(|v| v.as_object()).into_iter().flatten() {
        let t = Target { host: "github.com".into(), path: vec![owner.to_lowercase(), "x".into()] };
        let who = classify(&f.ids, &t).map(|i| i.name.clone());
        if let Some(i) = f.ids.iter_mut().find(|i| Some(&i.name) == who.as_ref() && i.claude_account.is_none()) {
            i.claude_account = acct.as_str().map(String::from);
        }
    }
    // an identity that owns nothing guards nothing
    f.ids.retain(|i| {
        let keep = !i.owners.is_empty() || have.contains(&i.name);
        if !keep {
            f.notes.push(format!("{} commits in no repo here; add it with its owners if you use it: wtd identity set {} --email {} --owner <login>", i.email, i.name, i.email));
        }
        keep
    });
    Ok(f)
}

/// Under the home folder: `~/…`.
fn tilde(p: &Path) -> String {
    match paths::home_dir().ok().and_then(|h| p.strip_prefix(h).ok().map(gitx::s)) {
        Some(r) => format!("~/{}", r.replace('\\', "/")),
        None => gitx::s(p),
    }
}

/// Every gh config dir with a login, the default one last.
fn gh_dirs() -> Vec<PathBuf> {
    let Ok(home) = paths::home_dir() else { return vec![] };
    let mut v: Vec<PathBuf> = std::fs::read_dir(home.join(".config")).map(|r| r.flatten().map(|e| e.path()).collect()).unwrap_or_default();
    v.retain(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("gh-")) && p.join("hosts.yml").is_file());
    v.sort();
    let default = if cfg!(windows) { std::env::var_os("APPDATA").map(|a| PathBuf::from(a).join("GitHub CLI")) } else { Some(home.join(".config").join("gh")) };
    v.extend(default.filter(|d| d.join("hosts.yml").is_file()));
    v
}

pub fn detect_main(dev: &Path, save: bool, person: bool) -> Result<i32> {
    let old = load(dev)?;
    let f = detect(dev)?;
    let new: Vec<&Identity> = f.ids.iter().filter(|i| !old.contains(i)).collect();
    if person {
        if new.is_empty() {
            println!("nothing new to propose.");
        } else {
            settings::table(&["identity", "email", "owners", "ssh key", "gh login", "claude account"], new.iter()
                .map(|i| vec![i.name.clone(), i.email.clone(), i.owners.join(", "), i.ssh_key.clone().unwrap_or_default(), i.gh_config_dir.clone().unwrap_or_default(), i.claude_account.clone().unwrap_or_default()]).collect())?;
        }
        for n in &f.notes {
            println!("note: {n}");
        }
    }
    if save && !new.is_empty() {
        let mut ids = old;
        for i in &new {
            upsert(&mut ids, (*i).clone())?;
        }
        super::save(dev, &ids)?;
    } else if save && !person && new.is_empty() {
        bail!("nothing new to save");
    }
    if person && !new.is_empty() {
        println!("{}", if save { "saved. See where every repo stands: wtd identity check" } else { "nothing was saved. To save these: wtd identity detect --apply" });
    }
    if !person {
        settings::out(json!({ "ok": true, "saved": save, "identities": new, "notes": f.notes }))?;
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(name_for(Some(Path::new("/h/.gitconfig-work")), "a@b.test"), "work");
        assert_eq!(name_for(Some(Path::new("/h/acme.inc")), "a@b.test"), "acme");
        assert_eq!(name_for(None, "me@acme.example"), "acme");
        assert_eq!(name_for(Some(Path::new("/h/.gitconfig")), "me@gmail.com"), "personal");
    }
}
