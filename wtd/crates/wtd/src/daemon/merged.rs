//! Marks a worktree merged once its branch's PR is merged, and passes what it learns about PRs to the
//! daily log. Asks GitHub every few minutes: one `gh` call per repo owner, under that owner's login.
//!
//! A merge into the base branch usually leaves no trace in the worktree (squash, rebase), so the signal is
//! the PR itself: merged, and holding the worktree's current commit. Later local commits, uncommitted
//! changes, a working, limited or held session, or another open PR from the branch all mean "not done".
//! Each PR counts once, so a worktree put back to work stays that way. Nothing is archived or deleted.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use wtd_core::model::WorktreeKind;
use wtd_core::status::{apply, Event, Status};

use super::{git, now, usage, Daemon};
use crate::{daylog, gitx, paths, platforms, repos, settings, statusfile};

const FIRST: Duration = Duration::from_secs(20);
const EVERY: Duration = Duration::from_secs(180);
const GH_TIMEOUT: Duration = Duration::from_secs(45);
/// Branches asked about in one query.
const BATCH: usize = 30;
/// An owner gh can't answer for (offline, not logged in) is left alone this long.
const BACKOFF: i64 = 900;

#[derive(Default)]
pub(super) struct State {
    running: bool,
    /// owner → don't ask before
    retry_at: HashMap<String, i64>,
}

struct Ask {
    id: String,
    root: PathBuf,
    branch: String,
    repo: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Pr {
    pub number: u64,
    pub title: String,
    pub url: String,
    pub open: bool,
    /// Unix seconds.
    pub created: i64,
    pub merged: Option<i64>,
    /// The PR's last commits, its head among them.
    commits: Vec<String>,
    /// Opened by the login that asked.
    pub mine: bool,
}

pub(super) async fn run(d: Arc<Daemon>) {
    tokio::time::sleep(FIRST).await;
    let mut t = tokio::time::interval(EVERY);
    t.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        t.tick().await;
        poll(&d).await;
    }
}

/// Forget failures, so the next poll asks everyone again.
pub(super) fn retry_now(s: &mut State) {
    s.retry_at.clear();
}

pub(super) async fn poll(d: &Arc<Daemon>) {
    let rows: Vec<(String, String, PathBuf, String)> = {
        let mut inner = d.lock();
        let on = inner.auto.switches.clone();
        if inner.merged.running || !(on.done_on_merge || on.daily_log) {
            return;
        }
        inner.merged.running = true;
        inner.worktrees.values()
            .filter(|w| w.peer.is_none() && w.kind == WorktreeKind::Repo && !paths::repo_less(&w.slug) && !w.platform.is_wsl())
            .filter_map(|w| Some((w.id.clone(), w.slug.clone(), PathBuf::from(&w.path), w.git.branch.clone()?)))
            .collect()
    };
    let dev = d.dev.clone();
    let by_owner = tokio::task::spawn_blocking(move || asks(&dev, rows)).await.unwrap_or_default();
    let mut owners = vec![];
    for (owner, asks) in by_owner {
        if d.lock().merged.retry_at.get(&owner).is_some_and(|t| *t > now()) {
            continue;
        }
        let d = d.clone();
        // one owner's slow answer doesn't hold up another's
        owners.push(tokio::task::spawn_blocking(move || ask_owner(&d, &owner, &asks)));
    }
    for o in owners {
        let _ = o.await;
    }
    d.lock().merged.running = false;
}

/// Who to ask about what: worktrees on a branch of their own, by GitHub owner.
fn asks(dev: &Path, rows: Vec<(String, String, PathBuf, String)>) -> BTreeMap<String, Vec<Ask>> {
    let mut out: BTreeMap<String, Vec<Ask>> = BTreeMap::new();
    if rows.is_empty() || settings::which("gh").is_none() {
        return out;
    }
    let mut known: HashMap<String, (Option<String>, Vec<String>)> = HashMap::new();
    for (id, slug, root, branch) in rows {
        let (repo, shared) = known.entry(slug.clone()).or_insert_with(|| {
            let mut shared: Vec<String> = ["main", "master", "develop"].map(String::from).to_vec();
            shared.extend(repos::base(dev, &slug));
            shared.extend(repos::find(dev, &slug).filter(|r| r.path.is_dir()).map(|r| gitx::default_branch(&r.path)));
            let repo = repos::github_repo(dev, &slug)
                .or_else(|| settings::github_repo_from_url(&gitx::out(&["-C", &gitx::s(&root), "remote", "get-url", "origin"]).ok()?));
            (repo.filter(|r| plain(r)), shared)
        });
        if let Some(repo) = repo.clone().filter(|_| !shared.contains(&branch)) {
            let owner = repo.split('/').next().unwrap_or("").to_lowercase();
            out.entry(owner).or_default().push(Ask { id, root, branch, repo });
        }
    }
    out
}

/// `owner/name` that can go into a query as it is.
fn plain(repo: &str) -> bool {
    repo.split('/').count() == 2 && repo.split('/').all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c)))
}

fn query(asks: &[Ask]) -> String {
    let mut q = String::from("{viewer{login}");
    for (i, a) in asks.iter().enumerate() {
        let (owner, name) = a.repo.split_once('/').unwrap_or_default();
        q += &format!(
            " p{i}:repository(owner:\"{owner}\",name:\"{name}\"){{pullRequests(headRefName:{},first:5,orderBy:{{field:CREATED_AT,direction:DESC}}){{nodes{{\
             number title url state createdAt mergedAt headRefOid author{{login}} commits(last:50){{nodes{{commit{{oid}}}}}}}}}}}}",
            Value::from(a.branch.as_str())
        );
    }
    q + "}"
}

/// The answer to [`query`], a list per question; `None` for a repo GitHub wouldn't answer about.
fn parse(v: &Value, n: usize) -> Option<Vec<Option<Vec<Pr>>>> {
    let data = v.get("data").filter(|d| d.is_object())?;
    let me = data.pointer("/viewer/login").and_then(Value::as_str);
    let time = |p: &Value, k: &str| p.get(k).and_then(Value::as_str).and_then(usage::parse_rfc3339);
    let text = |p: &Value, k: &str| p.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let pr = |p: &Value| {
        let mut commits: Vec<String> = p.pointer("/commits/nodes").and_then(Value::as_array).into_iter().flatten()
            .filter_map(|c| c.pointer("/commit/oid")?.as_str().map(String::from)).collect();
        commits.push(text(p, "headRefOid"));
        Some(Pr {
            number: p.get("number")?.as_u64()?, title: text(p, "title"), url: text(p, "url"), open: p.get("state")?.as_str()? == "OPEN",
            created: time(p, "createdAt").unwrap_or(0), merged: time(p, "mergedAt"), commits,
            mine: me.is_some() && p.pointer("/author/login").and_then(Value::as_str) == me,
        })
    };
    Some((0..n).map(|i| Some(data.pointer(&format!("/p{i}/pullRequests/nodes"))?.as_array()?.iter().filter_map(pr).collect())).collect())
}

/// `gh` exits with an error when any part of a query fails, but still prints the rest.
fn gh(dev: &Path, owner: &str, query: &str) -> Option<Value> {
    let mut c = Command::new(settings::which("gh")?);
    if let Some(dir) = settings::gh_config_dir(dev, owner) {
        c.env("GH_CONFIG_DIR", dir);
    }
    c.args(["api", "graphql", "-f", &format!("query={query}")]);
    let (_, out) = platforms::output_within(c, GH_TIMEOUT).ok()?;
    serde_json::from_slice(&out).ok()
}

fn ask_owner(d: &Arc<Daemon>, owner: &str, asks: &[Ask]) {
    for part in asks.chunks(BATCH) {
        let Some(answers) = gh(&d.dev, owner, &query(part)).and_then(|v| parse(&v, part.len())) else {
            d.lock().merged.retry_at.insert(owner.to_string(), now() + BACKOFF);
            return;
        };
        for (a, prs) in part.iter().zip(answers) {
            let Some(prs) = prs.filter(|p| !p.is_empty()) else { continue };
            if d.lock().auto.switches.daily_log {
                daylog::prs(&d.dev, &a.id, &prs);
            }
            settle(d, a, &prs);
        }
    }
}

/// The merged PR that holds `head`, unless the branch has another one still open.
fn merged_with<'a>(prs: &'a [Pr], head: &str) -> Option<(&'a Pr, i64)> {
    if head.is_empty() || prs.iter().any(|p| p.open) {
        return None;
    }
    prs.iter().filter(|p| p.commits.iter().any(|c| c == head)).filter_map(|p| Some((p, p.merged?))).max_by_key(|(_, at)| *at)
}

fn settle(d: &Arc<Daemon>, a: &Ask, prs: &[Pr]) {
    {
        let inner = d.lock();
        let seen = inner.store.merged_prs.get(&a.id);
        let done = inner.worktrees.get(&a.id).is_some_and(|w| w.status == Status::Done);
        if !inner.auto.switches.done_on_merge || !prs.iter().any(|p| p.merged.is_some() && (done || !seen.is_some_and(|s| s.contains(&p.url)))) {
            return;
        }
    }
    let Ok(head) = gitx::out(&["-C", &gitx::s(&a.root), "rev-parse", "HEAD"]) else { return };
    let Some((pr, at)) = merged_with(prs, &head) else { return };
    // asked again now: the last background check may be minutes old
    let Some(g) = git::status(&a.root, now()) else { return };
    if g.dirty || g.branch.as_deref() != Some(a.branch.as_str()) {
        return;
    }
    if mark(d, a, pr, at) {
        eprintln!("[{}] {} is merged: PR #{}", now(), a.id, pr.number);
    }
}

fn mark(d: &Arc<Daemon>, a: &Ask, pr: &Pr, merged_at: i64) -> bool {
    let mut inner = d.lock();
    let old = statusfile::read(&a.root);
    let Some(mut w) = inner.worktrees.get(&a.id).cloned() else { return false };
    let busy = |s: Status| matches!(s, Status::Working | Status::Limited | Status::Reviewing | Status::Hold);
    let seen = inner.store.merged_prs.get(&a.id).is_some_and(|s| s.contains(&pr.url));
    if busy(old.status) || busy(w.status) || old.status == Status::Merged || (seen && old.status != Status::Done) {
        return false;
    }
    // put back to work since the merge: noted, never touched again; done (by hand or before merged existed) turns merged
    let settled = old.status != Status::Done && inner.store.reopened.get(&a.id).is_some_and(|t| *t >= merged_at);
    if !settled {
        let new = apply(old, &Event::Merged);
        if let Err(e) = statusfile::write(&d.dev, &a.id, &a.root, old, new) {
            eprintln!("[{}] marking {} merged: {e}", now(), a.id);
            return false;
        }
        w.status = new.status;
        w.last_activity = now();
        d.upsert(&mut inner, w);
    }
    if !seen {
        inner.store.merged_prs.entry(a.id.clone()).or_default().push(pr.url.clone());
    }
    if let Err(e) = inner.store.save(&d.dev) {
        eprintln!("[{}] saving store: {e}", now());
    }
    !settled
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn pr(url: &str, open: bool, merged: Option<i64>, commits: &[&str]) -> Pr {
        Pr { url: url.into(), open, merged, commits: commits.iter().map(|c| c.to_string()).collect(), ..Default::default() }
    }

    #[test]
    fn done_needs_a_merged_pr_that_holds_the_current_commit() {
        let m = pr("m", false, Some(5), &["a", "b"]);
        let hit = |prs: &[Pr], head: &str| merged_with(prs, head).map(|(p, _)| p.url.clone());
        assert_eq!(hit(&[m.clone()], "b").as_deref(), Some("m"));
        assert_eq!(hit(&[m.clone()], "a").as_deref(), Some("m"), "behind the PR: everything here is merged");
        assert_eq!(hit(&[m.clone()], "c"), None, "a later local commit");
        assert_eq!(hit(&[pr("closed", false, None, &["b"])], "b"), None);
        assert_eq!(hit(&[pr("o", true, None, &["b"]), m.clone()], "b"), None, "another PR is still open");
        assert_eq!(hit(&[m.clone(), pr("n", false, Some(9), &["b"])], "b").as_deref(), Some("n"));
        assert_eq!(hit(&[m], ""), None);
    }

    #[test]
    fn reads_a_partial_answer() {
        let v = json!({ "errors": [{ "message": "no such repo" }], "data": { "viewer": { "login": "me" }, "p0": null,
            "p1": { "pullRequests": { "nodes": [{ "number": 7, "title": "T", "url": "u", "state": "MERGED", "createdAt": "1970-01-01T00:00:01Z", "mergedAt": "1970-01-01T00:00:09Z",
                "headRefOid": "h", "author": { "login": "me" }, "commits": { "nodes": [{ "commit": { "oid": "g" } }] } }] } } } });
        let r = parse(&v, 3).unwrap();
        assert!(r[0].is_none() && r[2].is_none());
        let p = &r[1].as_ref().unwrap()[0];
        assert_eq!((p.number, p.open, p.created, p.merged, p.mine), (7, false, 1, Some(9), true));
        assert_eq!(p.commits, ["g", "h"]);
        assert!(parse(&json!({ "message": "Bad credentials" }), 1).is_none());
        assert!(parse(&json!({ "data": null }), 1).is_none());
    }

    #[test]
    fn branch_names_are_quoted() {
        let ask = |b: &str| Ask { id: String::new(), root: PathBuf::new(), branch: b.into(), repo: "o/n".into() };
        assert!(query(&[ask("a\"){x}")]).contains(r#"headRefName:"a\"){x}""#));
        assert!(plain("o/n.x") && !plain("o/n\"") && !plain("o") && !plain("/n"));
    }
}
