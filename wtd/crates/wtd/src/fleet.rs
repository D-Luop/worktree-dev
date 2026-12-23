//! See and drive the other sessions from a shell or from inside one:
//!
//!   wtd agent list [--repo <slug>] [--status <s>] [--json]
//!   wtd agent show <slug> <name>
//!   wtd agent tail <slug> <name> [n]                   the session's last n messages
//!   wtd agent send <slug> <name> <text…> | --file <p>  type instructions into it
//!   wtd agent fresh [<slug> <name>] [--account <a>]    a new conversation that starts from the plan
//!
//! `send` goes straight in only when a person types it in their own terminal. From inside a session it
//! becomes a request the user approves in VS Code, like the `fleet_send` MCP tool. That is a guard rail
//! for well-meaning agents, not a security boundary: they run as the same user.

use std::io::{IsTerminal, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use wtd_core::model::{split_peer, Worktree, DEV_ID};
use wtd_core::protocol::method;
use wtd_core::status::Status;

use crate::client::Client;
use crate::{gitx, handoff, paths, wsl_backend, wt};

/// The sender recorded for a message the user typed themselves.
pub const USER: &str = "user";

const LIST_USAGE: &str = "usage: agent list [--repo <slug>] [--status <working|input|pr|done|…>] [--json]";

/// `<slug> <name>` or `<slug>/<name>` (a unique short name is enough), and the arguments after it.
fn target<'a>(dev: &Path, args: &'a [String], usage: &str) -> Result<(String, &'a [String])> {
    let (slug, name, rest) = match args {
        [id, rest @ ..] if id.contains('/') => { let (s, n) = id.split_once('/').unwrap(); (s, n, rest) }
        [slug, name, rest @ ..] => (slug.as_str(), name.as_str(), rest),
        _ => bail!("usage: {usage}"),
    };
    if split_peer(slug).is_some() {
        let end = format!("/{name}");
        let ids: Vec<String> = crate::mcp::list(dev)?.into_iter().filter(|w| w.slug == slug && w.id.ends_with(&end)).map(|w| w.id).collect();
        let exact = format!("{slug}/{name}");
        return match ids.as_slice() {
            v if v.contains(&exact) => Ok((exact, rest)),
            [one] => Ok((one.clone(), rest)),
            [] => bail!("no worktree '{exact}' (`wtd peer ls` shows whether that side is connected)"),
            v => bail!("'{name}' is ambiguous: {}", v.join(", ")),
        };
    }
    Ok((format!("{slug}/{}", wt::resolve_name(dev, slug, name)?), rest))
}

fn now() -> i64 {
    crate::daemon::now()
}

/// `45s` · `12m` · `3h` · `4d`, or `-` when unknown.
fn age(secs: Option<i64>) -> String {
    match secs {
        None => "-".into(),
        Some(s) if s < 60 => format!("{}s", s.max(0)),
        Some(s) if s < 3600 => format!("{}m", s / 60),
        Some(s) if s < 86400 => format!("{}h", s / 3600),
        Some(s) => format!("{}d", s / 86400),
    }
}

fn idle(w: &Worktree) -> Option<i64> {
    (w.last_activity > 0).then(|| now() - w.last_activity)
}

/// `owner/repo#12` when the worktree is linked to a ticket.
fn ticket(dev: &Path, id: &str) -> Option<String> {
    let l = crate::ticket::link_of(dev, id)?;
    Some(format!("{}#{}", l["repo"].as_str()?, l["number"].as_u64()?))
}

fn account(dev: &Path, w: &Worktree) -> String {
    if w.peer.is_some() {
        return w.account.clone().unwrap_or_else(|| "-".into()); // only its own side knows which one it would use
    }
    let bound = || w.id.split_once('/').and_then(|(s, n)| wt::read_state(dev, "session-accounts", &wt::session_key(&wt::session_name(s, n))));
    w.account.clone().or_else(bound).unwrap_or_else(|| "default".into())
}

// --- list -------------------------------------------------------------------------------------------

fn rank(s: Status) -> usize {
    const ORDER: [&str; 11] = ["working", "input", "limited", "reviewing", "pr", "ir", "done", "hold", "stopped", "none", ""];
    ORDER.iter().position(|o| *o == s.as_str()).unwrap_or(ORDER.len())
}

fn word(s: Status) -> &'static str {
    if s == Status::None { "-" } else { s.as_str() }
}

fn select(all: Vec<Worktree>, repo: Option<&str>, status: Option<&str>) -> Vec<Worktree> {
    let mut v: Vec<Worktree> = all
        .into_iter()
        .filter(|w| w.id != DEV_ID && repo.is_none_or(|r| w.slug == r || w.slug.split_once('@').is_some_and(|(s, _)| s == r)) && status.is_none_or(|s| w.status.as_str() == s))
        .collect();
    v.sort_by(|a, b| rank(a.status).cmp(&rank(b.status)).then_with(|| a.id.cmp(&b.id)));
    v
}

pub fn list_main(args: &[String]) -> Result<i32> {
    let dev = paths::dev_root()?;
    let (mut repo, mut status, mut as_json) = (None, None, false);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--repo" => repo = Some(it.next().context(LIST_USAGE)?.as_str()),
            "--status" => status = Some(it.next().context(LIST_USAGE)?.as_str()),
            "--json" => as_json = true,
            o => bail!("unknown argument '{o}'\n{LIST_USAGE}"),
        }
    }
    let rows = select(crate::mcp::list(&dev)?, repo, status);
    if as_json {
        let v: Vec<Value> = rows.iter().map(|w| json!({
            "id": w.id, "repo": w.slug, "name": w.name, "status": w.status.as_str(), "live": w.live,
            "branch": w.git.branch, "ahead": w.git.ahead, "behind": w.git.behind, "dirty": w.git.dirty,
            "account": account(&dev, w), "ticket": ticket(&dev, &w.id), "idle_secs": idle(w), "plan": w.plan_title,
            "platform": w.platform, "path": w.path, "peer": w.peer, "unreachable": w.unreachable,
        })).collect();
        println!("{}", serde_json::to_string_pretty(&v)?);
        return Ok(0);
    }
    if rows.is_empty() {
        println!("no worktrees{}", if repo.is_some() || status.is_some() { " match" } else { " yet" });
        return Ok(0);
    }
    let width = rows.iter().map(|w| w.id.chars().count()).max().unwrap_or(0).clamp(8, 56);
    println!("{:<10} {:<5} {:<width$} {:<7} {:<5} {:<10} PLAN", "STATUS", "LIVE", "WORKTREE", "GIT", "IDLE", "TICKET");
    for w in &rows {
        let t = ticket(&dev, &w.id).and_then(|t| t.split_once('#').map(|(_, n)| format!("#{n}"))).unwrap_or_else(|| "-".into());
        println!("{:<10} {:<5} {:<width$} {:<7} {:<5} {:<10} {}", word(w.status), if w.unreachable { "away" } else if w.live { "yes" } else { "" }, w.id, git_mark(w), age(idle(w)), t,
            w.plan_title.as_deref().unwrap_or(""));
    }
    Ok(0)
}

/// `↑2●`: unpushed commits, uncommitted changes.
fn git_mark(w: &Worktree) -> String {
    if !w.git.known {
        return "?".into();
    }
    format!("{}{}", if w.git.ahead > 0 { format!("↑{}", w.git.ahead) } else { String::new() }, if w.git.dirty { "●" } else { "" })
}

// --- show -------------------------------------------------------------------------------------------

/// The first unticked step of a plan.
fn next_step(plan: &str) -> Option<String> {
    let l = plan.lines().find_map(|l| l.trim_start().strip_prefix("- [ ] "))?;
    Some(l.replace("**", "").trim().chars().take(140).collect())
}

pub fn show_main(args: &[String]) -> Result<i32> {
    let dev = paths::dev_root()?;
    let (id, _) = target(&dev, args, "agent show <slug> <name>")?;
    let w = crate::mcp::list(&dev)?.into_iter().find(|w| w.id == id).with_context(|| format!("no worktree '{id}'"))?;
    let row = |k: &str, v: &str| if !v.is_empty() { println!("  {k:<9} {v}") };
    println!("{id}");
    row("path", w.wsl_path.as_deref().unwrap_or(&w.path));
    let active = idle(&w).map(|s| format!(", last active {} ago", age(Some(s)))).unwrap_or_default();
    row("status", &format!("{} ({}){active}", word(w.status), if w.live { "session open" } else { "no session" }));
    let git = |a: &[&str]| crate::mcp::git_in(&w, a);
    let base = if paths::repo_less(&w.slug) { String::new() } else {
        match crate::repos::base(&dev, &w.slug) { Some(b) => format!("origin/{b}"), None => git(&["rev-parse", "--abbrev-ref", "origin/HEAD"]) }
    };
    row("branch", &format!("{}{}  {}", w.git.branch.as_deref().unwrap_or("?"), if base.is_empty() { String::new() } else { format!(" (from {base})") }, git_mark(&w)));
    if !base.is_empty() {
        row("changes", git(&["diff", "--shortstat", &format!("{base}...HEAD")]).trim());
    }
    row("account", &account(&dev, &w));
    row("ticket", &ticket(&dev, &id).unwrap_or_default());
    let root = Path::new(&w.path);
    if let Ok(plan) = std::fs::read_to_string(crate::nudge::plan_path(root)) {
        let (done, open) = (plan.matches("- [x] ").count() + plan.matches("- [X] ").count(), plan.matches("- [ ] ").count());
        row("plan", &format!("{} ({done} of {} steps done)", w.plan_title.as_deref().unwrap_or("untitled"), done + open));
        row("next", &next_step(&plan).unwrap_or_default());
    }
    if root.join("pr-notes.md").is_file() {
        row("pr notes", &root.join("pr-notes.md").to_string_lossy());
    }
    for m in open_messages(&id) {
        row("message", &format!("#{} {} → {} [{}]", m["id"], m["from"].as_str().unwrap_or("?"), m["to"].as_str().unwrap_or("?"), m["state"].as_str().unwrap_or("?")));
    }
    Ok(0)
}

fn open_messages(id: &str) -> Vec<Value> {
    let r = Client::connect().ok().flatten().and_then(|mut c| c.request(method::MESSAGE_LIST, json!({ "worktree": id })).ok());
    r.and_then(|v| v.as_array().cloned()).unwrap_or_default().into_iter().filter(|m| matches!(m["state"].as_str(), Some("pending" | "queued"))).collect()
}

// --- tail -------------------------------------------------------------------------------------------

#[derive(Debug, PartialEq)]
struct Said {
    at: Option<i64>,
    role: String,
    text: String,
}

/// One transcript line (Claude or Codex) as a message, skipping tool traffic, subagents and injected text.
fn said(v: &Value) -> Option<Said> {
    let flag = |k: &str| v.get(k).and_then(Value::as_bool) == Some(true);
    if flag("isSidechain") || flag("isMeta") {
        return None;
    }
    let m = match v["type"].as_str()? {
        "user" | "assistant" => &v["message"],
        "response_item" if v["payload"]["type"] == "message" => &v["payload"],
        _ => return None,
    };
    let role = m["role"].as_str().or_else(|| v["type"].as_str()).filter(|r| matches!(*r, "user" | "assistant"))?;
    let text = match &m["content"] {
        Value::String(s) => s.clone(),
        Value::Array(a) => a.iter().filter(|b| matches!(b["type"].as_str(), Some("text" | "input_text" | "output_text"))).filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join("\n"),
        _ => return None,
    };
    if text.trim().is_empty() || (role == "user" && handoff::is_noise(&text)) {
        return None;
    }
    let at = v["timestamp"].as_str().and_then(crate::daemon::parse_rfc3339);
    Some(Said { at, role: role.into(), text: text.trim().into() })
}

/// The last `n` messages. Transcripts grow to hundreds of MB, so it reads back from the end only as far
/// as it needs to.
fn last_said(file: &Path, n: usize) -> Result<Vec<Said>> {
    let mut f = std::fs::File::open(file)?;
    let len = f.metadata()?.len();
    let mut take = 4u64 << 20;
    loop {
        let from = len.saturating_sub(take);
        f.seek(SeekFrom::Start(from))?;
        let mut buf = vec![];
        (&mut f).take(len - from).read_to_end(&mut buf)?;
        let text = String::from_utf8_lossy(&buf);
        // the first line is cut unless this is the whole file
        let mut v: Vec<Said> = text.lines().skip(usize::from(from > 0)).filter_map(|l| serde_json::from_str(l).ok()).filter_map(|v| said(&v)).collect();
        if v.len() >= n || from == 0 {
            return Ok(v.split_off(v.len().saturating_sub(n)));
        }
        take *= 8;
    }
}

fn newest_first(mut v: Vec<PathBuf>) -> Vec<PathBuf> {
    v.sort_by_key(|p| std::cmp::Reverse(std::fs::metadata(p).and_then(|m| m.modified()).ok()));
    v
}

/// A provider's login folders in `home`: the default one, then each named account.
fn logins(home: &Path, provider: &str) -> Vec<PathBuf> {
    let named = std::fs::read_dir(home.join(format!(".{provider}-accounts"))).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir());
    std::iter::once(home.join(format!(".{provider}"))).chain(named).collect()
}

/// A worktree's transcripts, whichever account wrote them, newest first: the session may have moved
/// accounts, and `/clear` starts a new file.
fn transcripts(dev: &Path, id: &str) -> Result<Vec<PathBuf>> {
    let (home, cwd) = match wsl_backend::find(dev, id) {
        Some(e) => (wsl_backend::path::unc(&e.distro, &wsl_backend::home(dev, &e.distro)?), PathBuf::from(e.wsl_path)),
        None => (paths::home_dir()?, paths::worktree_path(dev, id)),
    };
    let (slug, name) = id.split_once('/').context("expected <slug>/<name>")?;
    let bound = wt::read_state(dev, "session-accounts", &wt::session_key(&wt::session_name(slug, name))).unwrap_or_default();
    let codex = || newest_first(logins(&home, "codex").iter().filter_map(|h| handoff::codex_rollout(h, &cwd)).collect());
    let claude = || {
        let dirs = logins(&home, "claude").into_iter().filter_map(|h| crate::agent::transcript(&h, &cwd, "x").parent().map(Path::to_path_buf));
        let files = dirs.flat_map(|d| std::fs::read_dir(d).into_iter().flatten().flatten().map(|e| e.path()));
        newest_first(files.filter(|p| p.extension().is_some_and(|e| e == "jsonl")).collect())
    };
    Ok(if bound.contains("codex:") { [codex(), claude()].concat() } else { [claude(), codex()].concat() })
}

pub fn tail_main(args: &[String]) -> Result<i32> {
    const USAGE: &str = "agent tail <slug> <name> [messages]";
    let dev = paths::dev_root()?;
    let (id, rest) = target(&dev, args, USAGE)?;
    let n: usize = match rest { [] => 6, [n] => n.parse().ok().filter(|n| *n > 0).with_context(|| format!("usage: {USAGE}"))?, _ => bail!("usage: {USAGE}") };
    for f in transcripts(&dev, &id)? {
        let msgs = last_said(&f, n)?;
        let Some(last) = msgs.last() else { continue };
        println!("{id}: last {} message(s){}", msgs.len(), last.at.map(|t| format!(", the latest {} ago", age(Some(now() - t)))).unwrap_or_default());
        for m in &msgs {
            println!("\n[{}] {}", m.at.map(crate::daemon::fmt_local).unwrap_or_else(|| "?".into()), m.role);
            println!("{}", handoff::clip(&m.text, 2000).lines().map(|l| format!("    {l}")).collect::<Vec<_>>().join("\n"));
        }
        return Ok(0);
    }
    bail!("no conversation on disk for {id} yet")
}

// --- send -------------------------------------------------------------------------------------------

/// The worktree whose session this command runs in: `None` when a person runs it.
pub fn caller() -> Option<String> {
    let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    if let Some(id) = var("WTD_WORKTREE") {
        return Some(id);
    }
    if var("CLAUDECODE").is_none() && !crate::sys::in_session() {
        return None;
    }
    let here = paths::dev_root().ok().zip(std::env::current_dir().ok()).and_then(|(dev, d)| paths::resolve_worktree(&dev, &d));
    Some(here.map(|r| r.id).unwrap_or_else(|| DEV_ID.into()))
}

/// Send `body` to `id`'s session: straight in from the user, for approval from another session. Returns
/// what happened, in words.
pub fn send(dev: &Path, id: &str, body: &str) -> Result<String> {
    let mut c = Client::connect_required()?;
    let params = match caller() {
        Some(from) => json!({ "from_dir": gitx::s(&paths::worktree_root(dev, &from)), "to": id, "body": body }),
        None if std::io::stdin().is_terminal() => json!({ "from_user": true, "to": id, "body": body }),
        None => bail!("run this in a terminal of your own: from a script it can't tell whether you or an agent is sending"),
    };
    let r = c.request(method::MESSAGE_SEND, params)?;
    Ok(match r["state"].as_str() {
        Some("delivered") => format!("sent to {id}"),
        Some("queued") if split_peer(id).is_some() => format!("queued for {id}: it goes over as soon as {} is connected, and in once its session is open and its turn has ended", split_peer(id).unwrap().0),
        Some("queued") if r["live"] == true => format!("queued for {id}: it goes in when the current turn ends"),
        Some("queued") => format!("queued for {id}, which isn't running: it goes in once the session is open (agent {})", id.replacen('/', " ", 1)),
        _ => format!("message #{} to {id} waits for the user's approval in VS Code (the notification, or the \"awaiting approval\" item in the status bar). Tell them; approving in chat doesn't release it.", r["id"]),
    })
}

pub fn send_main(args: &[String]) -> Result<i32> {
    const USAGE: &str = "agent send <slug> <name> <text…> | --file <path>";
    let dev = paths::dev_root()?;
    let (id, rest) = target(&dev, args, USAGE)?;
    let body = match rest {
        [] => bail!("usage: {USAGE}"),
        [f, p] if f == "--file" => std::fs::read_to_string(paths::normalize(p)).with_context(|| format!("reading {p}"))?,
        [f, ..] if f == "--file" => bail!("usage: {USAGE}"),
        words => words.join(" "),
    };
    println!("{}", send(&dev, &id, &body)?);
    Ok(0)
}

/// Must a prompt for `id` go through [`send`] rather than on the new process's command line? A session
/// that is already open would drop it; and for a conversation another agent started, it is a message to
/// that agent.
pub fn is_message(dev: &Path, id: &str) -> bool {
    let live = Client::connect().ok().flatten().and_then(|mut c| c.request(method::FLEET_GET, json!({ "id": id })).ok()).is_some_and(|w| w["live"] == true);
    let Some((slug, name)) = id.split_once('/') else { return live };
    let key = wt::session_key(&wt::session_name(slug, name));
    let started = || [key.clone(), format!("{key}.codex")].iter().any(|k| wt::read_state(dev, "session-ids", k).is_some());
    live || (started() && caller().is_some())
}

// --- fresh ------------------------------------------------------------------------------------------

pub fn fresh_main(args: &[String]) -> Result<i32> {
    const USAGE: &str = "agent fresh [<slug> <name>] [--account <a>|codex:<a>]";
    let dev = paths::dev_root()?;
    let mut args = args.to_vec();
    let account = match args.iter().position(|a| a == "--account" || a == "-a") {
        Some(i) if i + 1 < args.len() => { args.remove(i); Some(args.remove(i)) }
        Some(_) => bail!("usage: {USAGE}"),
        None => None,
    };
    let me = caller();
    let id = if args.is_empty() {
        let r = paths::resolve_worktree(&dev, &std::env::current_dir()?).filter(|r| r.id != DEV_ID);
        r.with_context(|| format!("not inside a worktree. usage: {USAGE}"))?.id
    } else {
        target(&dev, &args, USAGE)?.0
    };
    if me.as_ref().is_some_and(|m| *m != id) {
        bail!("only the user can restart another worktree's agent");
    }
    let (slug, name) = id.split_once('/').unwrap();
    let key = wt::session_key(&wt::session_name(slug, name));
    let live = crate::mcp::list(&dev)?.iter().any(|w| w.id == id && w.live);
    if let Some(a) = &account {
        crate::settings::require_login(a)?;
        wt::write_state(&dev, "session-accounts", &key, a)?;
    }
    handoff::write(&dev, &key, &handoff::render_fresh(&paths::worktree_root(&dev, &id)))?;
    if !live {
        println!("{id} starts a new conversation from its plan when you next open it");
        return Ok(0);
    }
    println!("{id}: ending this conversation; the next one starts from the plan");
    if me.is_some() {
        println!("open the worktree again to start it");
    }
    crate::agent::main(&["stop".into(), slug.into(), name.into()])?; // from inside, this ends us too
    let still_up = || crate::mcp::list(&dev).is_ok_and(|v| v.iter().any(|w| w.id == id && w.live));
    for _ in 0..50 {
        if !still_up() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    crate::agent::main(&[slug.into(), name.into(), "--detach".into()])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wt_(id: &str, status: Status) -> Worktree {
        let (slug, name) = id.split_once('/').unwrap();
        Worktree { id: id.into(), slug: slug.into(), name: name.into(), status, ..Default::default() }
    }

    #[test]
    fn list_filters_and_puts_active_work_first() {
        let all = || vec![wt_("a/feat/x", Status::Done), wt_("b/fix/y", Status::Working), wt_("a/fix/z", Status::Input), Worktree { id: DEV_ID.into(), ..Default::default() }];
        let ids = |v: Vec<Worktree>| v.into_iter().map(|w| w.id).collect::<Vec<_>>();
        assert_eq!(ids(select(all(), None, None)), ["b/fix/y", "a/fix/z", "a/feat/x"]);
        assert_eq!(ids(select(all(), Some("a"), None)), ["a/fix/z", "a/feat/x"]);
        assert_eq!(ids(select(all(), Some("a"), Some("done"))), ["a/feat/x"]);
        let theirs = || vec![wt_("a@win/feat/x", Status::Done), wt_("ab/x", Status::Done)];
        assert_eq!(ids(select(theirs(), Some("a"), None)), ["a@win/feat/x"]);
        assert_eq!(ids(select(theirs(), Some("a@win"), None)), ["a@win/feat/x"]);
    }

    #[test]
    fn ages() {
        assert_eq!([None, Some(5), Some(125), Some(7300), Some(200_000)].map(age), ["-", "5s", "2m", "2h", "2d"]);
    }

    #[test]
    fn finds_the_next_step() {
        assert_eq!(next_step("# P\n- [x] **One**\n- [ ] **Two — wire it:** now\n- [ ] Three").as_deref(), Some("Two — wire it: now"));
        assert_eq!(next_step("# P\n- [x] One"), None);
    }

    #[test]
    fn tail_keeps_what_was_said() {
        let f = std::env::temp_dir().join(format!("wtd-tail-{}.jsonl", std::process::id()));
        std::fs::write(&f, concat!(
            r#"{"type":"user","timestamp":"2026-01-02T03:04:05Z","message":{"role":"user","content":"add a page"}}"#, "\n",
            r#"{"type":"user","isMeta":true,"message":{"role":"user","content":"injected"}}"#, "\n",
            r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"On it."},{"type":"tool_use","name":"Edit","input":{}}]}}"#, "\n",
            r#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result","content":"ok"}]}}"#, "\n",
            r#"{"type":"assistant","isSidechain":true,"message":{"role":"assistant","content":[{"type":"text","text":"subagent"}]}}"#, "\n",
            r#"{"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"Codex too."}]}}"#, "\n",
            r#"{"type":"response_item","payload":{"type":"message","role":"developer","content":[{"type":"input_text","text":"rules"}]}}"#, "\n",
        )).unwrap();
        let texts = |n| last_said(&f, n).unwrap().into_iter().map(|s| s.text).collect::<Vec<_>>();
        assert_eq!(texts(9), ["add a page", "On it.", "Codex too."]);
        assert_eq!(texts(1), ["Codex too."]);
        assert_eq!(last_said(&f, 9).unwrap()[0].at, Some(1_767_323_045));
        std::fs::remove_file(f).ok();
    }
}
