//! What the git hooks refuse once identities are configured. Each hook runs `wtd guard <hook> …`:
//!
//! - `prepare-commit-msg` (commit, amend, merge, cherry-pick, revert; `--no-verify` doesn't skip it): the
//!   committer is the repo's identity, and so is the author of a new commit. An amended or picked commit may
//!   keep a third party as its author, never another identity.
//! - `pre-rebase`, `pre-applypatch`: git runs no per-commit hook there, so only the committer is checked.
//! - `pre-push`: the owner pushed to, and every commit and tag that is new there.
//!
//! Not covered until the push: `commit-tree`, `fast-import`, filter tools, `rebase`/`am` with `--no-verify`,
//! and git clients that run no hooks. Nothing on this side covers `push --no-verify`.

use std::io::Write;
use std::process::Stdio;

use anyhow::{bail, Context, Result};

use super::{classify, foreign, git, home, ident, remote_target, Home, Identity, Target};
use crate::gitx;

/// Hooks installed for identities, on top of the `pre-push` every repo has.
pub const HOOKS: &[&str] = &["prepare-commit-msg", "pre-rebase", "pre-applypatch"];

const SHOWN: usize = 5;

fn refuse(what: &str, why: String, fix: String) -> i32 {
    eprintln!("worktree-dev: {what} refused. {why}\n  Fix: {fix}");
    1
}

pub fn no_identity_fix(ids: &[Identity], owner: &str) -> String {
    let names: Vec<&str> = ids.iter().map(|i| i.name.as_str()).collect();
    format!("wtd identity set {} --owner {owner}", if names.len() == 1 { names[0].to_string() } else { format!("<{}>", names.join("|")) })
}

/// `git commit`, `rebase` and `am` in the current repo.
pub fn commit(ids: &[Identity], strict: bool, hook: &str, args: &[String]) -> Result<i32> {
    let what = match hook { "pre-rebase" => "rebase", "pre-applypatch" => "am", _ => "commit" };
    let Some(Home { target, identity, .. }) = home(ids, None) else { return Ok(0) };
    let owner = target.owner();
    let Some(me) = identity else {
        return Ok(if strict { refuse(what, format!("{owner} belongs to no identity (strict is on)."), no_identity_fix(ids, &owner)) } else { 0 });
    };
    let whose = |email: &str| foreign(ids, me, email).map(|i| format!(" ('{}')", i.name)).unwrap_or_default();
    let expected = format!("{owner} belongs to '{}' ({})", me.name, me.email);

    if let Some(c) = ident(None, "GIT_COMMITTER_IDENT").filter(|c| !me.owns_email(c)) {
        let fix = if git(None, &["config", "user.email"]).is_some_and(|e| me.owns_email(&e)) {
            "unset GIT_COMMITTER_EMAIL GIT_AUTHOR_EMAIL".to_string()
        } else {
            let flag = std::env::var("GIT_CONFIG_PARAMETERS").is_ok_and(|p| p.to_ascii_lowercase().contains("user.email"));
            format!("git config user.email {}{}", me.email, if flag { "   (and leave out -c user.email)" } else { "" })
        };
        return Ok(refuse(what, format!("{expected}, but git would commit as {c}{}.", whose(&c)), fix));
    }
    if hook != "prepare-commit-msg" {
        return Ok(0);
    }
    let git_dir = std::path::PathBuf::from(git(None, &["rev-parse", "--git-dir"]).unwrap_or_default());
    if git_dir.join("rebase-merge").exists() || git_dir.join("rebase-apply").exists() {
        return Ok(0); // rewording or squashing existing commits; the push checks their authors
    }
    // git's own arguments follow the hook's name: the message file, then where the message came from
    let reused = args.get(2).is_some_and(|s| s == "commit");
    let picking = !reused && git_dir.join("CHERRY_PICK_HEAD").exists(); // `cherry-pick` itself doesn't export the author
    let existing = picking || reused;
    let author = if picking {
        git(None, &["log", "-1", "--no-show-signature", "--format=%ae", "CHERRY_PICK_HEAD"])
    } else {
        // git exports the author it settled on (--author, -C, --amend, the environment)
        std::env::var("GIT_AUTHOR_EMAIL").ok().filter(|e| !e.is_empty()).or_else(|| ident(None, "GIT_AUTHOR_IDENT"))
    };
    let Some(a) = author.filter(|a| !me.owns_email(a)) else { return Ok(0) };
    if existing && foreign(ids, me, &a).is_none() {
        return Ok(0);
    }
    let fix = if picking {
        "git commit -C CHERRY_PICK_HEAD --reset-author".to_string()
    } else if existing {
        "add --reset-author, e.g. git commit --amend --reset-author --no-edit".to_string()
    } else {
        "commit again without --author (and unset GIT_AUTHOR_EMAIL if it is set)".to_string()
    };
    Ok(refuse(what, format!("{expected}, but the author is {a}{}.", whose(&a)), fix))
}

/// One line of pre-push's stdin.
struct Ref<'a> {
    local: &'a str,
    remote_ref: &'a str,
    remote: &'a str,
}

fn refs(input: &str) -> Vec<Ref<'_>> {
    input.lines().filter_map(|l| {
        let f: Vec<&str> = l.split_whitespace().collect();
        (f.len() == 4).then(|| Ref { local: f[1], remote_ref: f[2], remote: f[3] })
    }).collect()
}

fn zero(sha: &str) -> bool {
    sha.bytes().all(|b| b == b'0')
}

pub fn push(ids: &[Identity], strict: bool, remote: &str, url: &str, input: &str) -> Result<i32> {
    // git hands over the URL it really pushes to; a folder on this computer is known by its configured URL
    let target = Target::parse(url).map(Target::resolved).or_else(|| (remote != url).then(|| remote_target(None, remote, true)).flatten());
    let home = home(ids, None);
    let home_id = home.as_ref().and_then(|h| h.identity);
    let to = target.as_ref().and_then(|t| classify(ids, t));
    if let Some(t) = &target {
        let owner = t.owner();
        match (to, home_id) {
            (Some(to), Some(h)) if to.name != h.name => {
                let hr = &home.as_ref().unwrap().remote;
                let fix = if hr == remote {
                    format!("point {hr} at one owner: git config --unset-all remote.{hr}.pushurl   (or fix the insteadOf rule in your git config)")
                } else {
                    format!("git push {hr} HEAD")
                };
                return Ok(refuse("push", format!("{owner} belongs to '{}', but this repo belongs to '{}' ({}).", to.name, h.name, home.as_ref().unwrap().target.owner()), fix));
            }
            (None, _) if strict => return Ok(refuse("push", format!("{owner} belongs to no identity (strict is on)."), no_identity_fix(ids, &owner))),
            (None, _) => eprintln!("worktree-dev: note: {owner} belongs to no identity. To say whose it is: {}", no_identity_fix(ids, &owner)),
            _ => {}
        }
    }
    let Some(me) = to.or(home_id) else { return Ok(0) };
    let refs = refs(input);
    let bad = commits(ids, me, &refs)?;
    if !bad.is_empty() {
        return Ok(refuse_commits(me, &bad));
    }
    if let Some((name, email, whose)) = tags(ids, me, &refs)? {
        let tag = name.trim_start_matches("refs/tags/");
        return Ok(refuse("push", format!("Tag {tag} was made by {email} ('{whose}'), but this goes to '{}' ({}).", me.name, me.email),
            format!("git tag -f -a {tag} {tag}^{{}}   (makes it again as you)")));
    }
    Ok(0)
}

struct Bad {
    sha: String,
    role: &'static str,
    email: String,
    whose: String,
    subject: String,
}

/// Commits new to the remote that carry another identity's email, newest first. Whatever a remote of no
/// other identity already has is published there, so it isn't new (an upstream's history, a first push to a
/// fork); what only another identity's remote has is.
fn commits(ids: &[Identity], me: &Identity, refs: &[Ref]) -> Result<Vec<Bad>> {
    let mut revs = String::new();
    for r in refs.iter().filter(|r| !zero(r.local)) {
        revs += &format!("{}\n", r.local);
        if !zero(r.remote) {
            revs += &format!("^{}\n", r.remote);
        }
    }
    if revs.is_empty() {
        return Ok(vec![]); // deletes only
    }
    let known: Vec<String> = git(None, &["remote"]).unwrap_or_default().lines()
        .filter(|r| {
            let whose = |push| remote_target(None, r, push).and_then(|t| classify(ids, &t).map(|i| i.name.clone()));
            [whose(false), whose(true)].into_iter().flatten().all(|n| n == me.name)
        })
        .map(|r| format!("--remotes={r}")).collect();
    // --ignore-missing: a force push replaces commits we may never have fetched
    let mut args = vec!["--no-replace-objects", "log", "--topo-order", "--no-show-signature", "--no-color", "--format=%h%x00%ae%x00%ce%x00%s", "--ignore-missing", "--stdin"];
    if !known.is_empty() {
        args.push("--not");
        args.extend(known.iter().map(String::as_str));
    }
    let out = piped(&args, &revs)?;
    let mut bad = vec![];
    for l in String::from_utf8_lossy(&out).lines() {
        let f: Vec<&str> = l.splitn(4, '\0').collect();
        let [sha, ae, ce, subject] = f[..] else { continue };
        if let Some((role, email, i)) = [("author", ae), ("committer", ce)].into_iter().find_map(|(r, e)| Some((r, e, foreign(ids, me, e)?))) {
            bad.push(Bad { sha: sha.into(), role, email: email.into(), whose: i.name.clone(), subject: subject.into() });
        }
    }
    Ok(bad)
}

fn refuse_commits(me: &Identity, bad: &[Bad]) -> i32 {
    let mut why = format!("This goes to '{}' ({}), but {} commit{} another identity's email:", me.name, me.email, bad.len(), if bad.len() == 1 { " has" } else { "s have" });
    for b in bad.iter().take(SHOWN) {
        why += &format!("\n    {} {} {} ('{}'): {}", b.sha, b.role, b.email, b.whose, b.subject);
    }
    if bad.len() > SHOWN {
        why += &format!("\n    … and {} more", bad.len() - SHOWN);
    }
    let oldest = &bad[bad.len() - 1];
    let from = if git(None, &["rev-parse", "--verify", "--quiet", &format!("{}^", oldest.sha)]).is_some() { format!("{}^", oldest.sha) } else { "--root".into() };
    let me_first = if git(None, &["config", "user.email"]).is_some_and(|e| me.owns_email(&e)) { String::new() } else { format!("git config user.email {} && ", me.email) };
    // other people's commits in the range keep their author
    let email = &bad.iter().find(|b| b.role == "author").unwrap_or(oldest).email;
    refuse("push", why, format!("{me_first}git rebase -r {from} --exec 'test \"$(git log -1 --format=%ae)\" != {email} || r=--reset-author; git commit --amend --no-edit $r'"))
}

/// The first new annotated tag made by another identity: (ref, email, identity).
fn tags(ids: &[Identity], me: &Identity, refs: &[Ref]) -> Result<Option<(String, String, String)>> {
    let new: Vec<&Ref> = refs.iter().filter(|r| r.remote_ref.starts_with("refs/tags/") && !zero(r.local) && r.local != r.remote).collect();
    if new.is_empty() {
        return Ok(None);
    }
    let out = piped(&["--no-replace-objects", "cat-file", "--batch"], &new.iter().map(|r| format!("{}\n", r.local)).collect::<String>())?;
    let mut rest = &out[..];
    for r in new {
        let Some(nl) = rest.iter().position(|b| *b == b'\n') else { break };
        let head = String::from_utf8_lossy(&rest[..nl]).to_string();
        let f: Vec<&str> = head.split(' ').collect();
        let [_, kind, size] = f[..] else { bail!("git cat-file: {head}") };
        let size: usize = size.parse().context("git cat-file")?;
        let body = rest.get(nl + 1..nl + 1 + size).context("git cat-file: short read")?;
        rest = rest.get(nl + 2 + size..).unwrap_or_default();
        if kind != "tag" {
            continue;
        }
        let text = String::from_utf8_lossy(body);
        let email = text.lines().take_while(|l| !l.is_empty()).find_map(|l| Some(l.strip_prefix("tagger ")?.rsplit_once('<')?.1.split_once('>')?.0.to_string()));
        if let Some((e, i)) = email.and_then(|e| foreign(ids, me, &e).map(|i| (e.clone(), i))) {
            return Ok(Some((r.remote_ref.to_string(), e, i.name.clone())));
        }
    }
    Ok(None)
}

/// Run git with `input` on stdin. Failing is an error: a push we can't check doesn't go.
fn piped(args: &[&str], input: &str) -> Result<Vec<u8>> {
    let mut c = gitx::git().args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().context("running git")?;
    let mut stdin = c.stdin.take().unwrap();
    let text = input.to_string();
    let w = std::thread::spawn(move || stdin.write_all(text.as_bytes()));
    let o = c.wait_with_output()?;
    let _ = w.join();
    if !o.status.success() {
        bail!("couldn't check the commits being pushed: {}", String::from_utf8_lossy(&o.stderr).trim());
    }
    Ok(o.stdout)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_refs() {
        let r = refs("refs/heads/a aaa refs/heads/a 000\n(delete) 000 refs/heads/b bbb\njunk\n");
        assert_eq!(r.len(), 2);
        assert!(zero(r[0].remote) && !zero(r[0].local) && zero(r[1].local));
    }

    #[test]
    fn names_the_fix() {
        let ids = super::super::tests::two();
        assert_eq!(no_identity_fix(&ids[..1], "github.com/x"), "wtd identity set personal --owner github.com/x");
        assert_eq!(no_identity_fix(&ids, "github.com/x"), "wtd identity set <personal|work> --owner github.com/x");
    }
}
