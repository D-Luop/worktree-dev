//! The GitHub steps around a pull request. They change GitHub, so nothing runs them on its own.
//!
//!   wtd push                     push this branch: to origin when you may, else to your fork of it
//!   wtd draft-pr [--dry-run]     open this branch's draft PR from pr-notes.md, or update the open draft
//!   wtd ticket link-branch       create this branch on GitHub, linked to its issue ("Development")
//!
//! GitHub links a branch to an issue only while creating it, so `link-branch` runs before the first push.
//! A fork is the `fork` remote; `origin` stays upstream, so `origin/<base>` still means the base.

use std::path::Path;

use anyhow::{bail, Context, Result};
use serde_json::Value;

use crate::gitx::{self, s};
use crate::settings::gh_json_as;
use crate::{paths, repos};

struct Here {
    root: String,
    branch: String,
    /// `owner/name` of origin.
    gh: String,
    base: String,
    /// The remote the branch is pushed to, and its `owner/name`: origin's, or a fork's.
    remote: String,
    head_gh: String,
}

impl Here {
    fn of(dev: &Path, id: &str) -> Result<Here> {
        let slug = id.split('/').next().unwrap_or("");
        let repo = repos::require(dev, slug)?;
        let gh = crate::settings::github_repo_from_url(&repo.url).with_context(|| format!("{slug}'s origin isn't on GitHub"))?;
        let root = s(&paths::worktree_root(dev, id));
        let branch = gitx::out(&["-C", &root, "branch", "--show-current"])?;
        if branch.is_empty() {
            bail!("no branch is checked out here");
        }
        let base = crate::changes::worktree_base(dev, slug, Path::new(&root))
            .filter(|b| gitx::ref_exists(Path::new(&root), &format!("refs/remotes/origin/{b}"))) // a PR can't go into a branch only we have
            .or_else(|| repos::base(dev, slug)).unwrap_or_else(|| gitx::default_branch(&repo.path));
        if base == branch {
            bail!("'{branch}' is the branch PRs go into");
        }
        let remote = tracking_remote(&root, &branch).unwrap_or_else(|| "origin".into());
        let head_gh = match remote.as_str() {
            "origin" => gh.clone(),
            r => crate::settings::github_repo_from_url(&gitx::out(&["-C", &root, "remote", "get-url", r])?).with_context(|| format!("the {r} remote isn't on GitHub"))?,
        };
        Ok(Here { root, branch, gh, base, remote, head_gh })
    }

    fn git(&self, args: &[&str]) -> Result<String> {
        gitx::out(&[&["-C", self.root.as_str()], args].concat())
    }

    fn api(&self, args: &[&str]) -> Result<Value> {
        gh_json_as(self.gh.split('/').next(), &[&["api"], args].concat())
    }

    /// The commit the branch's remote has for it.
    fn pushed(&self) -> Result<Option<String>> {
        Ok(self.git(&["ls-remote", &self.remote, &format!("refs/heads/{}", self.branch)])?.split_whitespace().next().map(String::from))
    }

    fn from_fork(&self) -> bool {
        !self.head_gh.eq_ignore_ascii_case(&self.gh)
    }
}

/// `branch.<b>.remote`, when the branch has one.
fn tracking_remote(root: &str, branch: &str) -> Option<String> {
    gitx::out(&["-C", root, "config", &format!("branch.{branch}.remote")]).ok().filter(|r| !r.is_empty() && r != ".")
}

/// A PR's `head`, as GitHub names it in both its search and its create calls.
fn pr_head(head_gh: &str, branch: &str) -> String {
    format!("{}:{branch}", head_gh.split('/').next().unwrap_or(""))
}

/// The fork's URL, over the same transport as origin's, so the same credentials work.
fn fork_url(origin_url: &str, fork: &str) -> String {
    if origin_url.starts_with("git@") || origin_url.starts_with("ssh://") { format!("git@github.com:{fork}.git") } else { format!("https://github.com/{fork}.git") }
}

pub fn push_main(args: &[String]) -> Result<i32> {
    if !args.is_empty() {
        bail!("usage: wtd push");
    }
    let root = gitx::out(&["rev-parse", "--show-toplevel"]).context("not inside a git worktree")?;
    let git = |a: &[&str]| gitx::out(&[&["-C", root.as_str()], a].concat());
    let branch = git(&["branch", "--show-current"])?;
    if branch.is_empty() {
        bail!("HEAD is detached: there's no branch to push");
    }
    let (remote, fresh) = match tracking_remote(&root, &branch).filter(|r| r != "origin") {
        Some(r) => (r, false),
        None => choose_remote(&root)?,
    };
    // a fork GitHub was only just asked for can take a few seconds to exist
    let mut tries = if fresh { 6 } else { 1 };
    loop {
        tries -= 1;
        match gitx::run(&["-C", &root, "push", "-u", &remote, "HEAD"]) {
            Ok(()) => break,
            Err(_) if tries > 0 => {
                eprintln!("waiting for GitHub to finish creating the fork…");
                std::thread::sleep(std::time::Duration::from_secs(5));
            }
            Err(e) => return Err(e),
        }
    }
    let url = git(&["remote", "get-url", &remote]).unwrap_or_default();
    println!("pushed {branch} to {remote} ({})", crate::settings::github_repo_from_url(&url).unwrap_or(url));
    Ok(0)
}

/// origin when you may push to it (or GitHub can't say), else the `fork` remote, forking first if needed.
/// The bool is whether the fork was just asked for.
fn choose_remote(root: &str) -> Result<(String, bool)> {
    let origin_url = gitx::out(&["-C", root, "remote", "get-url", "origin"]).context("this repo has no origin remote")?;
    let Some(gh) = crate::settings::github_repo_from_url(&origin_url) else { return Ok(("origin".into(), false)) };
    let owner = gh.split('/').next();
    let can = match gh_json_as(owner, &["api", &format!("repos/{gh}"), "--jq", ".permissions.push"]) {
        Ok(v) => v != false,
        Err(e) => {
            eprintln!("couldn't ask GitHub whether you may push to {gh} ({e:#}); pushing to origin");
            true
        }
    };
    if can {
        return Ok(("origin".into(), false));
    }
    if gitx::ok(&["-C", root, "remote", "get-url", "fork"]) {
        return Ok(("fork".into(), false));
    }
    // GitHub answers with your existing fork when there is one
    let f = gh_json_as(owner, &["api", "-X", "POST", &format!("repos/{gh}/forks")])?;
    let fork = f["full_name"].as_str().context("GitHub's answer had no fork name")?;
    gitx::out(&["-C", root, "remote", "add", "fork", &fork_url(&origin_url, fork)])?;
    println!("you can't push to {gh}, so this branch goes to your fork {fork} (the fork remote)");
    Ok(("fork".into(), true))
}

/// `pr-notes.md` as (title, body): its first `## ` heading and what follows.
fn split_notes(notes: &str) -> (Option<String>, String) {
    let Some((before, rest)) = notes.split_once("## ").filter(|(b, _)| b.is_empty() || b.ends_with('\n')) else { return (None, notes.trim().into()) };
    let (title, body) = rest.split_once('\n').unwrap_or((rest, ""));
    (Some(title.trim().to_string()).filter(|t| !t.is_empty()), format!("{}{}", before, body).trim().to_string())
}

/// Does `body` already mention the ticket (`#12`, not `#123`; or its URL)?
fn mentions(body: &str, repo: &str, n: u64) -> bool {
    let ends = |needle: String| body.match_indices(&needle).any(|(i, _)| !body[i + needle.len()..].starts_with(|c: char| c.is_ascii_digit()));
    ends(format!("#{n}")) || ends(format!("{repo}/issues/{n}"))
}

pub fn draft_main(args: &[String]) -> Result<i32> {
    let dry = match args { [] => false, [a] if a == "--dry-run" => true, _ => bail!("usage: wtd draft-pr [--dry-run]") };
    let dev = paths::dev_root()?;
    let id = paths::resolve_worktree(&dev, &std::env::current_dir()?).filter(|r| r.id.contains('/')).context("not inside a worktree")?.id;
    let h = Here::of(&dev, &id)?;
    if h.pushed()?.as_deref() != Some(h.git(&["rev-parse", "HEAD"])?.as_str()) {
        bail!("push the branch first (wtd push): {} doesn't have your latest commit", h.remote);
    }
    let notes = std::fs::read_to_string(Path::new(&h.root).join("pr-notes.md")).unwrap_or_default();
    let (title, mut body) = split_notes(&notes);
    // a heading that only repeats the branch name says nothing; the branch's first commit does
    let title = match title.filter(|t| *t != h.branch) {
        Some(t) => t,
        None => {
            let log = h.git(&["log", "--reverse", "--no-merges", "--format=%s", &format!("origin/{}..HEAD", h.base)])?;
            log.lines().next().map(String::from).with_context(|| format!("nothing on this branch that origin/{} doesn't have", h.base))?
        }
    };
    // a mention, not a closing keyword: whether merging closes the issue is the user's to write in the notes
    if let Some(l) = crate::ticket::link_of(&dev, &id) {
        if let (Some(repo), Some(n)) = (l["repo"].as_str(), l["number"].as_u64()) {
            if !mentions(&body, repo, n) {
                body = format!("{body}\n\nRefs {}#{n}", if repo == h.gh { "" } else { repo }).trim().to_string();
            }
        }
    }
    let head = pr_head(&h.head_gh, &h.branch);
    let open = h.api(&[&format!("repos/{}/pulls?state=open&head={head}", h.gh)])?;
    let existing = open.as_array().and_then(|a| a.first()).cloned();
    if let Some(p) = existing.as_ref().filter(|p| p["draft"] != true) {
        println!("this branch's PR is already up for review, so it was left alone: {}", p["html_url"].as_str().unwrap_or("?"));
        return Ok(0);
    }
    if dry {
        let from = if h.from_fork() { head.clone() } else { h.branch.clone() };
        let to = if h.from_fork() { format!("{}:{}", h.gh, h.base) } else { h.base.clone() };
        println!("would {} on {}: {from} → {to}\n\n{title}\n\n{body}", if existing.is_some() { "update the draft PR" } else { "open a draft PR" }, h.gh);
        return Ok(0);
    }
    let (t, b) = (format!("title={title}"), format!("body={body}"));
    let (verb, r) = match existing.as_ref().and_then(|p| p["number"].as_u64()) {
        Some(n) => ("updated", h.api(&["-X", "PATCH", &format!("repos/{}/pulls/{n}", h.gh), "-f", &t, "-f", &b])?),
        None => {
            let (path, hd, bs) = (format!("repos/{}/pulls", h.gh), format!("head={head}"), format!("base={}", h.base));
            let mut a = vec!["-X", "POST", &path, "-f", &t, "-f", &b, "-f", &hd, "-f", &bs, "-F", "draft=true"];
            // from a fork, the maintainers may push fixes onto the branch
            if h.from_fork() {
                a.extend(["-F", "maintainer_can_modify=true"]);
            }
            ("opened", h.api(&a)?)
        }
    };
    println!("{verb} the draft PR: {}", r["html_url"].as_str().context("GitHub's answer had no PR address")?);
    Ok(0)
}

pub fn link_branch(dev: &Path, id: &str) -> Result<i32> {
    let l = crate::ticket::link_of(dev, id).with_context(|| format!("{id} isn't linked to an issue (wtd ticket link {id} <issue>)"))?;
    let (repo, n) = (l["repo"].as_str().unwrap_or(""), l["number"].as_u64().unwrap_or(0));
    let h = Here::of(dev, id)?;
    if h.pushed()?.is_some() {
        bail!("'{}' is already on GitHub, and GitHub only links a branch while creating it. Link it by hand under Development on {repo}#{n}", h.branch);
    }
    let issue = h.api(&[&format!("repos/{repo}/issues/{n}")])?;
    if issue.get("pull_request").is_some() {
        bail!("{repo}#{n} is a pull request, not an issue");
    }
    let node = |v: &Value| v["node_id"].as_str().map(String::from).context("GitHub's answer had no node id");
    // where the branch forked, so the first push is a fast-forward
    let oid = h.git(&["merge-base", "HEAD", &format!("origin/{}", h.base)])?;
    let r = h.api(&["graphql", "-f", &format!("i={}", node(&issue)?), "-f", &format!("r={}", node(&h.api(&[&format!("repos/{}", h.gh)])?)?),
        "-f", &format!("n=refs/heads/{}", h.branch), "-f", &format!("o={oid}"), "-f",
        "query=mutation($i:ID!,$r:ID!,$n:String!,$o:GitObjectID!){createLinkedBranch(input:{issueId:$i,repositoryId:$r,name:$n,oid:$o}){linkedBranch{ref{name}}}}"])?;
    if r.pointer("/data/createLinkedBranch/linkedBranch/ref/name").and_then(Value::as_str) != Some(h.branch.as_str()) {
        bail!("GitHub didn't link the branch{}", r.pointer("/errors/0/message").and_then(Value::as_str).map(|m| format!(": {m}")).unwrap_or_default());
    }
    let track = format!("refs/heads/{0}:refs/remotes/origin/{0}", h.branch);
    if h.git(&["fetch", "--quiet", "origin", &track]).is_ok() {
        let _ = h.git(&["branch", "--quiet", "--set-upstream-to", &format!("origin/{}", h.branch)]);
    }
    println!("created {} on GitHub, linked to {repo}#{n}", h.branch);
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_become_title_and_body() {
        assert_eq!(split_notes("## fix: a thing\n\nWhy.\n\n### Notes\n- x\n"), (Some("fix: a thing".into()), "Why.\n\n### Notes\n- x".into()));
        assert_eq!(split_notes("### Notes\njust text"), (None, "### Notes\njust text".into()));
        assert_eq!(split_notes(""), (None, String::new()));
    }

    #[test]
    fn finds_a_ticket_mention() {
        assert!(mentions("Closes #12.", "o/n", 12) && mentions("see https://github.com/o/n/issues/12", "o/n", 12));
        assert!(!mentions("Closes #123", "o/n", 12) && !mentions("", "o/n", 12));
    }

    #[test]
    fn head_names_the_repo_owner() {
        assert_eq!(pr_head("up/proj", "feat/x"), "up:feat/x");
        assert_eq!(pr_head("me/proj-fork", "feat/x"), "me:feat/x");
    }

    #[test]
    fn fork_url_keeps_origins_transport() {
        assert_eq!(fork_url("git@github.com:up/proj.git", "me/proj"), "git@github.com:me/proj.git");
        assert_eq!(fork_url("ssh://git@github.com/up/proj", "me/proj"), "git@github.com:me/proj.git");
        assert_eq!(fork_url("https://github.com/up/proj", "me/proj"), "https://github.com/me/proj.git");
    }

    #[test]
    fn reads_the_branch_tracking_remote() {
        let t = std::env::temp_dir().join(format!("wtd-pr-{}", std::process::id()));
        std::fs::create_dir_all(&t).unwrap();
        let r = s(&t);
        gitx::out(&["init", "-q", &r]).unwrap();
        assert_eq!(tracking_remote(&r, "feat/x"), None);
        gitx::out(&["-C", &r, "config", "branch.feat/x.remote", "fork"]).unwrap();
        assert_eq!(tracking_remote(&r, "feat/x").as_deref(), Some("fork"));
        gitx::out(&["-C", &r, "config", "branch.local.remote", "."]).unwrap();
        assert_eq!(tracking_remote(&r, "local"), None);
        std::fs::remove_dir_all(&t).ok();
    }
}
