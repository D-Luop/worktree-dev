//! `wtd daylog`: what got done, per day, repo and task, in as few words as possible.
//!
//! Built from facts that cost nothing: your commits, PRs opened and merged (see daemon/merged.rs), worktrees
//! marked PR-ready, in review or done, linked tickets, and lines you add yourself. The daemon records them
//! as they happen, so they outlive the worktree; the log itself is put together when it is looked at.
//!
//! Records: `.wtd/state/daylog/<YYYY-MM>.jsonl` (UTC month). A record belongs to the day it was where this
//! machine is, daylight saving included. Each carries the repo's owner, so work and personal can be told apart.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use wtd_core::model::WorktreeKind;
use wtd_core::status::Status;

use crate::daemon::{merged::Pr, now, scan, usage_parse_date};
use crate::docs::{esc, percent_decode, percent_encode, Response};
use crate::review::stamp;
use crate::{automation::Switches, gitx, paths, platforms, repos, run, settings, sys};

const DAY: i64 = 86_400;
/// Older commits and PRs are not picked up.
const LOOK_BACK: i64 = 31 * DAY;
const PAGE_DAYS: i64 = 14;
/// Commit subjects shown for a task without a PR title to go by.
const SUBJECTS: usize = 3;
/// Finished days that may still get a summary.
const SUMMARY_DAYS: i64 = 3;
const SUMMARY_TRIES: u32 = 3;

const USAGE: &str = "usage: wtd daylog [today|yesterday|<YYYY-MM-DD>|week] [--owner <owner>|none] [--json]
       wtd daylog add [--repo <slug>] \"<text>\"";

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Event {
    /// Unix seconds.
    t: i64,
    repo: String,
    /// Who the repo belongs to on its host; empty when it has no remote.
    owner: String,
    /// The worktree's name; empty for work on no worktree.
    task: String,
    /// commit | opened | merged | done | ir | pr | ticket | note
    kind: String,
    text: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    url: String,
    /// The same fact is recorded once.
    key: String,
}

// --- recording --------------------------------------------------------------------------------------

fn dir(dev: &Path) -> PathBuf {
    paths::state_dir(dev).join("daylog")
}

fn month_file(dev: &Path, t: i64) -> PathBuf {
    dir(dev).join(stamp(t, "%Y-%m.jsonl"))
}

fn read_file(p: &Path) -> Vec<Event> {
    std::fs::read_to_string(p).unwrap_or_default().lines().filter_map(|l| serde_json::from_str(l).ok()).collect()
}

fn append(dev: &Path, events: Vec<Event>) -> std::io::Result<()> {
    static WRITER: Mutex<()> = Mutex::new(());
    let _here = WRITER.lock().unwrap_or_else(|p| p.into_inner());
    let mut months: BTreeMap<PathBuf, Vec<Event>> = BTreeMap::new();
    for e in events {
        months.entry(month_file(dev, e.t)).or_default().push(e);
    }
    for (p, new) in months {
        let mut known: HashSet<String> = read_file(&p).into_iter().map(|e| e.key).collect();
        let lines: String = new.into_iter().filter(|e| known.insert(e.key.clone())).filter_map(|e| serde_json::to_string(&e).ok()).map(|l| l + "\n").collect();
        if !lines.is_empty() {
            std::fs::create_dir_all(dir(dev))?;
            // one write, so another process's lines can't land in the middle (reading drops repeats)
            std::fs::OpenOptions::new().create(true).append(true).open(&p)?.write_all(lines.as_bytes())?;
        }
    }
    Ok(())
}

/// Never fails the caller: the log is a by-product of what it was doing.
fn record(dev: &Path, events: Vec<Event>) {
    if events.is_empty() || !Switches::load(dev).daily_log {
        return;
    }
    if let Err(e) = append(dev, events) {
        eprintln!("[{}] daily log: {e}", now());
    }
}

fn owner_of(dev: &Path, slug: &str, root: &Path) -> String {
    if let Some(r) = repos::github_repo(dev, slug) {
        return r.split('/').next().unwrap_or("").to_string();
    }
    let url = repos::find(dev, slug).map(|r| r.url).filter(|u| !u.is_empty())
        .or_else(|| gitx::out(&["-C", &gitx::s(root), "remote", "get-url", "origin"]).ok()).unwrap_or_default();
    settings::url_owner(&url).unwrap_or("").to_string()
}

/// A fact about a worktree, with everything but what happened filled in.
fn about(dev: &Path, id: &str) -> Option<Event> {
    let (slug, name) = id.split_once('/')?;
    if paths::repo_less(slug) {
        return None;
    }
    Some(Event { t: now(), repo: slug.into(), owner: owner_of(dev, slug, &paths::worktree_root(dev, id)), task: name.into(), ..Default::default() })
}

pub fn milestone(dev: &Path, id: &str, s: Status) {
    let Some(e) = about(dev, id) else { return };
    let kind = s.as_str().to_string();
    record(dev, vec![Event { key: format!("{kind}:{id}:{}", day_of(e.t)), kind, ..e }]);
}

pub fn ticket(dev: &Path, id: &str, repo: &str, number: u64) {
    let Some(e) = about(dev, id) else { return };
    let text = if repo.split('/').next().is_some_and(|o| o.eq_ignore_ascii_case(&e.owner)) { format!("#{number}") } else { format!("{repo}#{number}") };
    record(dev, vec![Event { kind: "ticket".into(), key: format!("ticket:{id}:{repo}#{number}"), url: format!("https://github.com/{repo}/issues/{number}"), text, ..e }]);
}

/// What GitHub said about the PRs of a worktree's branch: the ones this user opened.
pub(crate) fn prs(dev: &Path, id: &str, prs: &[Pr]) {
    let since = now() - LOOK_BACK;
    let facts: Vec<(&str, i64, &Pr)> = prs.iter().filter(|p| p.mine)
        .flat_map(|p| [Some(("opened", p.created, p)), p.merged.map(|t| ("merged", t, p))]).flatten().filter(|(_, t, _)| *t > since).collect();
    let Some(e) = about(dev, id).filter(|_| !facts.is_empty()) else { return };
    record(dev, facts.into_iter().map(|(kind, t, p)| Event {
        t, kind: kind.into(), text: format!("#{} {}", p.number, p.title), url: p.url.clone(), key: format!("{kind}:{}", p.url), ..e.clone()
    }).collect());
}

/// Record this user's commits: each worktree's own, then the ones made on the base branch directly.
pub fn capture(dev: &Path) {
    if !Switches::load(dev).daily_log {
        return;
    }
    let mut out = vec![];
    let mut bases: HashMap<String, Option<String>> = HashMap::new();
    for w in scan::scan(dev).into_iter().filter(|w| w.kind == WorktreeKind::Repo && !w.platform.is_wsl()) {
        let root = PathBuf::from(&w.path);
        let base = bases.entry(w.slug.clone()).or_insert_with(|| base_ref(dev, &w.slug, &root)).clone();
        let e = Event { repo: w.slug.clone(), owner: owner_of(dev, &w.slug, &root), task: w.name.clone(), ..Default::default() };
        out.extend(commits(&root, "HEAD", base.as_deref(), &e));
    }
    for r in repos::all(dev).into_iter().filter(|r| r.wsl().is_none() && r.path.is_dir()) {
        if let Some(b) = base_ref(dev, &r.slug, &r.path) {
            let e = Event { repo: r.slug.clone(), owner: owner_of(dev, &r.slug, &r.path), ..Default::default() };
            out.extend(commits(&r.path, &b, None, &e));
        }
    }
    record(dev, out);
}

fn base_ref(dev: &Path, slug: &str, root: &Path) -> Option<String> {
    let repo = repos::find(dev, slug).map(|r| r.path).filter(|p| p.is_dir()).unwrap_or_else(|| root.to_path_buf());
    let b = repos::base(dev, slug).unwrap_or_else(|| gitx::default_branch(&repo));
    [format!("refs/remotes/origin/{b}"), format!("refs/heads/{b}")].into_iter().find(|r| gitx::ref_exists(&repo, r))
}

fn commits(root: &Path, tip: &str, not: Option<&str>, about: &Event) -> Vec<Event> {
    let dir = gitx::s(root);
    let Some(me) = gitx::out(&["-C", &dir, "config", "user.email"]).ok().filter(|e| !e.is_empty()) else { return vec![] };
    let since = format!("--since=@{}", now() - LOOK_BACK);
    let exclude = not.map(|n| format!("^{n}"));
    let mut args = vec!["-C", &dir, "log", "--no-merges", &since, "--format=%at%x1f%ae%x1f%ce%x1f%s", tip];
    args.extend(exclude.as_deref());
    args.push("--");
    let Ok(log) = gitx::out(&args) else { return vec![] };
    log.lines().filter_map(|l| {
        let mut f = l.splitn(4, '\x1f');
        let (t, author, committer, subject) = (f.next()?.parse::<i64>().ok()?, f.next()?, f.next()?, f.next()?);
        // GitHub's own commits are squashed PRs, which the PR itself stands for
        let mine = author.eq_ignore_ascii_case(&me) && !(not.is_none() && committer == "noreply@github.com");
        // a rebase keeps the author's time and the subject, so it isn't new work
        (mine && t > now() - LOOK_BACK).then(|| Event { t, kind: "commit".into(), text: subject.into(), key: format!("commit:{}:{t}:{subject}", about.repo), ..about.clone() })
    }).collect()
}

// --- the log ----------------------------------------------------------------------------------------

/// The local day a moment falls in, counted from 1970-01-01.
fn day_of(t: i64) -> i64 {
    (t + sys::local_offset_at(t)).div_euclid(DAY)
}

fn date(day: i64) -> String {
    stamp(day * DAY, "%Y-%m-%d")
}

fn weekday(day: i64) -> &'static str {
    ["Thursday", "Friday", "Saturday", "Sunday", "Monday", "Tuesday", "Wednesday"][day.rem_euclid(7) as usize]
}

#[derive(Debug, Default)]
struct Task {
    name: String,
    events: Vec<Event>,
}

#[derive(Debug)]
struct Repo {
    slug: String,
    owner: String,
    tasks: Vec<Task>,
}

#[derive(Debug)]
struct Day {
    day: i64,
    repos: Vec<Repo>,
    /// (owner, text)
    summaries: Vec<(String, String)>,
}

/// `none` picks what has no owner: local repos and notes made outside a repo.
fn owned(owner: &str, want: Option<&str>) -> bool {
    want.is_none_or(|w| owner.eq_ignore_ascii_case(w) || (owner.is_empty() && w == "none"))
}

fn load(dev: &Path, from: i64, to: i64) -> Vec<Event> {
    let mut files: Vec<PathBuf> = (from - 1..=to + 1).map(|d| month_file(dev, d * DAY)).collect();
    files.dedup();
    let mut seen = HashSet::new();
    let mut all: Vec<Event> = files.iter().flat_map(|p| read_file(p)).filter(|e| (from..=to).contains(&day_of(e.t)) && seen.insert(e.key.clone())).collect();
    all.sort_by_key(|e| e.t);
    all
}

/// The days that have anything, newest first.
fn days(dev: &Path, from: i64, to: i64, owner: Option<&str>) -> Vec<Day> {
    let words = read_summaries(dev);
    let mut out: BTreeMap<i64, Day> = BTreeMap::new();
    for e in load(dev, from, to).into_iter().filter(|e| owned(&e.owner, owner)) {
        let n = day_of(e.t);
        let day = out.entry(n).or_insert_with(|| Day { day: n, repos: vec![], summaries: vec![] });
        let i = day.repos.iter().position(|r| r.slug == e.repo && r.owner == e.owner).unwrap_or_else(|| {
            day.repos.push(Repo { slug: e.repo.clone(), owner: e.owner.clone(), tasks: vec![] });
            day.repos.len() - 1
        });
        let tasks = &mut day.repos[i].tasks;
        match tasks.iter_mut().find(|t| t.name == e.task) {
            Some(t) => t.events.push(e),
            None => tasks.push(Task { name: e.task.clone(), events: vec![e] }),
        }
    }
    for d in out.values_mut() {
        d.repos.sort_by(|a, b| (a.slug.is_empty(), &a.slug).cmp(&(b.slug.is_empty(), &b.slug)));
        let owners: std::collections::BTreeSet<String> = d.repos.iter().map(|r| r.owner.to_lowercase()).collect();
        d.summaries = owners.into_iter().filter_map(|o| Some((o.clone(), words.get(&summary_key(d.day, &o))?.clone()))).collect();
    }
    out.into_values().rev().collect()
}

/// A task's day as (text, link), most telling first.
fn done(t: &Task) -> Vec<(String, &str)> {
    let of = |k: &'static str| t.events.iter().filter(move |e| e.kind == k);
    let mut out: Vec<(String, &str)> = of("merged").map(|e| (format!("merged {}", e.text), e.url.as_str())).collect();
    let merged: HashSet<&str> = of("merged").map(|e| e.url.as_str()).collect();
    out.extend(of("opened").filter(|e| !merged.contains(e.url.as_str())).map(|e| (format!("opened {}", e.text), e.url.as_str())));
    let titled = !out.is_empty();
    if merged.is_empty() {
        let best = [("done", "done"), ("ir", "in review"), ("pr", "PR-ready")].into_iter().find(|(k, _)| of(k).next().is_some());
        out.extend(best.filter(|(k, _)| *k != "pr" || !titled).map(|(_, w)| (w.to_string(), "")));
    }
    let subjects: Vec<&str> = of("commit").map(|e| e.text.as_str()).collect();
    if titled && !subjects.is_empty() {
        out.push((format!("{} commit{}", subjects.len(), if subjects.len() == 1 { "" } else { "s" }), ""));
    } else {
        out.extend(subjects.iter().take(SUBJECTS).map(|s| (s.to_string(), "")));
        if subjects.len() > SUBJECTS {
            out.push((format!("+{} more", subjects.len() - SUBJECTS), ""));
        }
    }
    out.extend(of("note").map(|e| (e.text.clone(), "")));
    out.extend(of("ticket").map(|e| (format!("ticket {}", e.text), e.url.as_str())));
    out
}

fn to_text(days: &[Day]) -> String {
    let mut s = String::new();
    for d in days {
        s += &format!("{} {}\n", weekday(d.day), date(d.day));
        d.summaries.iter().for_each(|(_, t)| s += &format!("  {t}\n"));
        for r in &d.repos {
            s += &format!("  {}\n", if r.slug.is_empty() { "other" } else { &r.slug });
            for t in &r.tasks {
                let what = done(t).into_iter().map(|(w, _)| w).collect::<Vec<_>>().join("; ");
                s += &if t.name.is_empty() { format!("    {what}\n") } else { format!("    {}: {what}\n", t.name) };
            }
        }
    }
    s
}

fn to_json(days: &[Day]) -> Value {
    json!(days.iter().map(|d| json!({
        "date": date(d.day),
        "summaries": d.summaries.iter().map(|(o, t)| json!({ "owner": o, "text": t })).collect::<Vec<_>>(),
        "repos": d.repos.iter().map(|r| json!({
            "repo": r.slug, "owner": r.owner,
            "tasks": r.tasks.iter().map(|t| json!({ "task": t.name, "done": done(t).into_iter().map(|(w, _)| w).collect::<Vec<_>>(), "events": t.events })).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
    })).collect::<Vec<_>>())
}

// --- command ----------------------------------------------------------------------------------------

pub fn main(args: &[String]) -> Result<i32> {
    let dev = paths::dev_root()?;
    let (mut words, mut owner, mut repo, mut as_json) = (vec![], None, None, false);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--json" => as_json = true,
            "--owner" => owner = Some(it.next().context(USAGE)?.as_str()),
            "--repo" => repo = Some(it.next().context(USAGE)?.as_str()),
            "--" => words.extend(it.by_ref().map(String::as_str)),
            f if f.starts_with("--") => bail!("unknown option {f}\n{USAGE}"),
            w => words.push(w),
        }
    }
    if let ["add", text @ ..] = words.as_slice() {
        return add(&dev, repo, &text.join(" "));
    }
    let today = day_of(now());
    let (from, to) = match words.as_slice() {
        [] | ["today"] => (today, today),
        ["yesterday"] => (today - 1, today - 1),
        ["week"] => (today - 6, today),
        [d] if d.len() == 10 => usage_parse_date(d).map(|t| t.div_euclid(DAY)).filter(|n| date(*n) == **d).map(|n| (n, n)).with_context(|| format!("'{d}' is not a date\n{USAGE}"))?,
        _ => bail!("{USAGE}"),
    };
    capture(&dev);
    let days = days(&dev, from, to, owner);
    if as_json {
        return settings::out(to_json(&days));
    }
    print!("{}", to_text(&days));
    if days.is_empty() {
        println!("nothing recorded");
    }
    if !Switches::load(&dev).daily_log {
        println!("the daily log is off (wtd automation set daily-log on)");
    }
    Ok(0)
}

fn add(dev: &Path, repo: Option<&str>, text: &str) -> Result<i32> {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.is_empty() {
        bail!("{USAGE}");
    }
    let cwd = std::env::current_dir()?;
    let here = paths::resolve_worktree(dev, &cwd).and_then(|w| about(dev, &w.id));
    let e = match repo {
        Some(slug) => {
            let r = repos::require(dev, slug)?;
            here.filter(|e| e.repo == slug).unwrap_or_else(|| Event { repo: slug.into(), owner: owner_of(dev, slug, &r.path), ..Default::default() })
        }
        None => here.unwrap_or_default(),
    };
    let t = now();
    // written even when the log is off: it was asked for
    append(dev, vec![Event { t, kind: "note".into(), key: format!("note:{t}:{text}"), text, ..e }])?;
    Ok(0)
}

// --- page -------------------------------------------------------------------------------------------

/// `/daylog/[?owner=…]` of the docs site: the last two weeks, put together on each load.
pub(crate) fn page(dev: &Path, target: &str) -> Response {
    static LAST: Mutex<Option<(PathBuf, Instant)>> = Mutex::new(None);
    {
        let mut last = LAST.lock().unwrap_or_else(|p| p.into_inner());
        if !last.as_ref().is_some_and(|(d, t)| d == dev && t.elapsed() < Duration::from_secs(20)) {
            capture(dev);
            *last = Some((dev.to_path_buf(), Instant::now()));
        }
    }
    let owner = target.split_once('?').and_then(|(_, q)| q.split('&').find_map(|p| p.strip_prefix("owner="))).and_then(percent_decode);
    let today = day_of(now());
    let from = today - PAGE_DAYS + 1;
    let mut owners: Vec<String> = vec![];
    for e in load(dev, from, today) {
        if !owners.iter().any(|o| o.eq_ignore_ascii_case(&e.owner)) {
            owners.push(e.owner);
        }
    }
    owners.sort_by_key(|o| (o.is_empty(), o.to_lowercase()));
    let html = render(&days(dev, from, today, owner.as_deref()), &owners, owner.as_deref(), today, Switches::load(dev).daily_log);
    Response::new(200, "text/html; charset=utf-8", html).with("Cache-Control", "no-store")
}

fn link(text: &str, url: &str) -> String {
    if url.starts_with("https://") { format!("<a href=\"{}\">{}</a>", esc(url), esc(text)) } else { esc(text) }
}

fn render(days: &[Day], owners: &[String], owner: Option<&str>, today: i64, on: bool) -> String {
    let mut body = String::new();
    if owners.len() > 1 || owner.is_some() {
        let pick = |label: &str, href: String, current: bool| if current { format!("<strong>{}</strong>", esc(label)) } else { format!("<a href=\"{href}\">{}</a>", esc(label)) };
        let mut links = vec![pick("All", "./".into(), owner.is_none())];
        links.extend(owners.iter().map(|o| {
            let (label, value) = if o.is_empty() { ("No owner", "none") } else { (o.as_str(), o.as_str()) };
            pick(label, format!("?owner={}", percent_encode(value)), owner.is_some_and(|w| owned(o, Some(w))))
        }));
        body += &format!("<p>{}</p>\n", links.join(" · "));
    }
    if !on {
        body += "<p class=\"callout\">The daily log is off, so nothing new is recorded. Turn it on in Settings → Automation.</p>\n";
    }
    if days.is_empty() {
        body += "<p class=\"callout\">Nothing recorded in the last two weeks.</p>\n";
    }
    for d in days {
        let name = match today - d.day { 0 => "Today", 1 => "Yesterday", _ => weekday(d.day) };
        body += &format!("<details class=\"sec\"{}><summary><h2>{name}, {}</h2></summary>\n", if today - d.day < 7 { " open" } else { "" }, date(d.day));
        for (o, t) in &d.summaries {
            body += &format!("<p>{}{}</p>\n", if d.summaries.len() > 1 { format!("<strong>{}:</strong> ", esc(o)) } else { String::new() }, esc(t));
        }
        body += "<div class=\"table-wrap\"><table>\n<thead><tr><th>Repo</th><th>Task</th><th>Done</th></tr></thead><tbody>\n";
        for r in &d.repos {
            for t in &r.tasks {
                let what = done(t).iter().map(|(w, u)| link(w, u)).collect::<Vec<_>>().join("; ");
                let facts: String = t.events.iter().map(|e| format!("<li>{} {} {}</li>", stamp(e.t + sys::local_offset_at(e.t), "%H:%M"), esc(&e.kind), link(&e.text, &e.url))).collect();
                body += &format!("<tr class=\"expandable\"><td>{}</td><td>{}</td><td class=\"wrap\">{what}</td></tr>\n<tr class=\"detail\" hidden><td colspan=\"3\"><ul>{facts}</ul></td></tr>\n",
                    esc(if r.slug.is_empty() { "other" } else { &r.slug }), esc(&t.name));
            }
        }
        body += "</tbody></table></div>\n</details>\n";
    }
    format!(
        "<!doctype html>\n<html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <title>Daily log</title><link rel=\"stylesheet\" href=\"_assets/docsite.css\"><script src=\"_assets/docsite.js\" defer></script></head>\n<body><main>\n\
         <header><h1>Daily log</h1><p class=\"subtitle\">What got done in the last two weeks</p></header>\n{body}</main></body></html>\n"
    )
}

// --- summaries (off by default) ---------------------------------------------------------------------

fn summaries_file(dev: &Path) -> PathBuf {
    dir(dev).join("summaries.json")
}

fn read_summaries(dev: &Path) -> BTreeMap<String, String> {
    std::fs::read_to_string(summaries_file(dev)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn summary_key(day: i64, owner: &str) -> String {
    format!("{} {}", date(day), owner.to_lowercase())
}

/// The Claude login chosen for exactly this owner. No choice, no summary: one owner's work must not
/// reach another's account through a default.
fn account_for(cfg: &Value, owner: &str) -> Option<String> {
    let (_, v) = cfg.get("reviewAccounts")?.as_object()?.iter().find(|(k, _)| !owner.is_empty() && k.eq_ignore_ascii_case(owner))?;
    v.as_str().filter(|a| !a.is_empty()).map(String::from)
}

/// Have Claude put each finished day into a sentence or two, one owner at a time.
pub fn summarize(dev: &Path) {
    static TRIES: Mutex<BTreeMap<String, u32>> = Mutex::new(BTreeMap::new());
    let (cfg, today) = (settings::load_config(dev), day_of(now()));
    let Ok(home) = paths::home_dir() else { return };
    let mut owners: Vec<String> = load(dev, today - SUMMARY_DAYS, today - 1).into_iter().map(|e| e.owner.to_lowercase()).collect();
    owners.sort();
    owners.dedup();
    for owner in owners {
        let Some(login) = account_for(&cfg, &owner).and_then(|a| settings::account_dir(&home, "claude", &a).ok()).filter(|d| d.is_dir()) else { continue };
        for d in days(dev, today - SUMMARY_DAYS, today - 1, Some(&owner)).iter().filter(|d| d.summaries.is_empty()) {
            let key = summary_key(d.day, &owner);
            {
                let mut tries = TRIES.lock().unwrap_or_else(|p| p.into_inner());
                let n = tries.entry(key.clone()).or_default();
                if *n >= SUMMARY_TRIES {
                    continue;
                }
                *n += 1;
            }
            match ask(dev, &login, &to_text(std::slice::from_ref(d))) {
                Ok(text) => {
                    let mut all = read_summaries(dev);
                    all.insert(key, text);
                    let tmp = summaries_file(dev).with_extension("tmp");
                    let _ = serde_json::to_vec_pretty(&all).map_err(std::io::Error::from).and_then(|b| std::fs::write(&tmp, b)).and_then(|()| std::fs::rename(&tmp, summaries_file(dev)));
                }
                Err(e) => eprintln!("[{}] daily log summary: {e:#}", now()),
            }
        }
    }
}

fn ask(dev: &Path, login: &Path, facts: &str) -> Result<String> {
    let facts: String = facts.chars().take(12_000).collect();
    let prompt = format!("Below is a log of one day's work on software. Say what got done in one or two short plain sentences, for the person who did it. No preamble, no lists, nothing that isn't in the log.\n\n<log>\n{facts}</log>");
    let (exe, first) = run::command_for("claude");
    let mut c = Command::new(exe);
    c.args(first).args(["-p", &prompt, "--model", "haiku", "--tools", "", "--no-session-persistence", "--settings", r#"{"disableAllHooks":true}"#]);
    c.current_dir(dir(dev));
    if paths::home_dir().is_ok_and(|h| h.join(".claude") == login) { c.env_remove("CLAUDE_CONFIG_DIR") } else { c.env("CLAUDE_CONFIG_DIR", login) };
    let (ok, out) = platforms::output_within(c, Duration::from_secs(120))?;
    let text = String::from_utf8_lossy(&out).split_whitespace().collect::<Vec<_>>().join(" ");
    if !ok || text.is_empty() {
        bail!("claude gave no answer");
    }
    Ok(text.chars().take(600).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(kind: &str, text: &str, url: &str) -> Event {
        Event { kind: kind.into(), text: text.into(), url: url.into(), ..Default::default() }
    }

    fn line(events: Vec<Event>) -> String {
        done(&Task { name: "t".into(), events }).into_iter().map(|(w, _)| w).collect::<Vec<_>>().join("; ")
    }

    #[test]
    fn says_the_most_telling_thing_first_and_nothing_twice() {
        let c = |s: &str| ev("commit", s, "");
        assert_eq!(line(vec![c("a"), ev("opened", "#1 T", "u"), ev("done", "", ""), ev("merged", "#1 T", "u"), c("b")]), "merged #1 T; 2 commits");
        assert_eq!(line(vec![ev("pr", "", ""), ev("opened", "#1 T", "u"), c("a")]), "opened #1 T; 1 commit");
        assert_eq!(line(vec![c("a"), c("b"), c("c"), c("d"), c("e"), ev("pr", "", "")]), "PR-ready; a; b; c; +2 more");
        assert_eq!(line(vec![ev("ticket", "#4", "u"), ev("note", "called back", "")]), "called back; ticket #4");
    }

    #[test]
    fn records_once_and_keeps_owners_apart() {
        let t = std::env::temp_dir().join(format!("wtd-daylog-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        let at = 1_766_000_000;
        let e = |key: &str, owner: &str, t: i64| Event { t, key: key.into(), owner: owner.into(), repo: format!("r{owner}"), kind: "commit".into(), text: key.into(), ..Default::default() };
        append(&t, vec![e("a", "Work", at), e("a", "Work", at), e("b", "me", at)]).unwrap();
        append(&t, vec![e("a", "Work", at), e("c", "", at), e("old", "me", at - 40 * DAY)]).unwrap();
        let d = day_of(at);
        assert_eq!(load(&t, d, d).len(), 3);
        let repos = |o: Option<&str>| days(&t, d, d, o).iter().flat_map(|d| d.repos.iter().map(|r| r.slug.clone())).collect::<Vec<_>>();
        assert_eq!(repos(Some("work")), ["rWork"]);
        assert_eq!(repos(Some("none")), ["r"]);
        assert_eq!(repos(None), ["r", "rWork", "rme"]);
        assert_eq!(days(&t, d - 45, d, Some("me")).len(), 2, "reads across months");
        std::fs::remove_dir_all(&t).ok();
    }

    #[test]
    fn a_summary_needs_a_login_chosen_for_that_owner() {
        let cfg = json!({ "reviewAccounts": { "Work": "work" } });
        assert_eq!(account_for(&cfg, "work").as_deref(), Some("work"));
        assert_eq!(account_for(&cfg, "me"), None);
        assert_eq!(account_for(&cfg, ""), None);
        assert_eq!(account_for(&json!({}), "work"), None);
    }

    #[test]
    fn the_page_escapes_and_only_links_https() {
        let d = Day { day: 20_000, summaries: vec![], repos: vec![Repo { slug: "r".into(), owner: "o".into(), tasks: vec![Task { name: "<b>".into(), events: vec![ev("opened", "#1 <script>", "javascript:x")] }] }] };
        let h = render(&[d], &["o".into(), String::new()], None, 20_000, true);
        assert!(h.contains("&lt;script&gt;") && !h.contains("<script>") && !h.contains("javascript:x"));
        assert!(h.contains("?owner=none") && h.contains("Today, 2024-10-04"));
    }
}
