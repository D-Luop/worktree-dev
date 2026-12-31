//! `wtd agent` — open/create a worktree and its agent session (the old agent.sh), plus `ls`, `stop`,
//! `rm`, `done|pr|wip`; and `wtd close`, `wtd archive`, `wtd assistant`.
//!
//!   agent <slug> <name> [--from <ref>] [--account <a>|codex:<a>|default] [--issue-file <md>]
//!                       [--no-claude] [--no-auto | --mode <m>] [--detach] [--prompt <text> | --prompt-file <md>]
//!                       [--parent <delegate-id|none>] [--platform windows|wsl:<distro>] [ref-token…]
//!   agent delegate <slug>                        the repo's delegator (docs/research home; spawns worktrees)
//!   agent list|show|tail|send|fresh …            the other sessions (see fleet.rs)
//!   agent stop [<slug> <name>] | agent rm <slug> <name> [--branch] [--force] [-y]
//!   agent done | agent pr | agent wip            (inside a worktree)

use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde_json::json;
use wtd_core::model::Platform;
use wtd_core::protocol::method;
use wtd_core::status::{apply, Event};

use crate::client::Client;
use crate::gitx::{self, s};
use crate::wt::{self, session_key, session_name};
use crate::{paths, platforms, statusfile, wsl_backend};

pub(crate) fn confirm(question: &str, default_yes: bool) -> bool {
    if !std::io::stdin().is_terminal() {
        return default_yes;
    }
    print!("{question} {} ", if default_yes { "[Y/n]" } else { "[y/N]" });
    let _ = std::io::stdout().flush();
    let mut a = String::new();
    let _ = std::io::stdin().lock().read_line(&mut a);
    match a.trim().to_lowercase().as_str() {
        "" => default_yes,
        "y" | "yes" => true,
        _ => false,
    }
}

/// The worktree the current directory is in.
fn here(dev: &Path) -> Result<paths::WtRef> {
    let cwd = std::env::current_dir()?;
    paths::resolve_worktree(dev, &cwd).with_context(|| format!("{} is not inside a worktree-dev worktree", cwd.display()))
}

fn apply_status(dev: &Path, r: &paths::WtRef, ev: Event, word: &str) -> Result<wtd_core::status::Status> {
    let old = statusfile::read(&r.root);
    let new = apply(old, &ev);
    if new != old {
        statusfile::write(dev, &r.id, &r.root, old, new)?;
    }
    if let Ok(Some(mut c)) = Client::connect() {
        let _ = c.notify(method::HOOK, wtd_core::protocol::HookParams { dir: s(&r.root), event: word.into(), status: new.status, resets_at: new.resets_at, changed: new != old });
    }
    Ok(new.status)
}

fn stop_sessions(id: &str) -> u64 {
    Client::connect().ok().flatten().and_then(|mut c| c.request(method::SESSION_STOP, json!({ "id": id })).ok()).and_then(|v| v["stopped"].as_u64()).unwrap_or(0)
}

pub fn main(args: &[String]) -> Result<i32> {
    let dev = paths::dev_root()?;
    match args.first().map(String::as_str) {
        Some("done") | Some("pr") | Some("ir") | Some("wip") | Some("working") => {
            let word = if args[0] == "working" { "wip" } else { args[0].as_str() };
            let r = here(&dev)?;
            if word == "pr" {
                crate::guard::check_pr(&dev, &r)?; // the repo's PR guardrails (no-op when none are enabled)
            }
            let st = apply_status(&dev, &r, Event::from_word(word, "").unwrap(), word)?;
            println!("marked {} as '{}'", r.root.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(), st.as_str());
            Ok(0)
        }
        Some("hold") => {
            let r = match (args.get(1), args.get(2)) {
                (Some(slug), Some(name)) => { let id = format!("{slug}/{name}"); paths::WtRef { root: paths::worktree_root(&dev, &id), id } }
                _ => here(&dev)?,
            };
            if !r.root.is_dir() {
                bail!("no worktree '{}'", r.id);
            }
            apply_status(&dev, &r, Event::Hold, "hold")?;
            println!("{} is on hold (its session ends); reopen it to resume", r.id);
            stop_sessions(&r.id);
            Ok(0)
        }
        Some("list") | Some("ls") | Some("sessions") | Some("ps") => crate::fleet::list_main(&args[1..]),
        Some("show") => crate::fleet::show_main(&args[1..]),
        Some("tail") => crate::fleet::tail_main(&args[1..]),
        Some("send") => crate::fleet::send_main(&args[1..]),
        Some("fresh") => crate::fleet::fresh_main(&args[1..]),
        Some("stop") | Some("kill") => {
            let id = match (args.get(1), args.get(2)) {
                (Some(slug), Some(name)) => format!("{slug}/{name}"),
                _ => here(&dev)?.id,
            };
            let root = paths::worktree_root(&dev, &id);
            if root.is_dir() {
                apply_status(&dev, &paths::WtRef { id: id.clone(), root }, Event::SessionEnd, "sessionend")?;
            }
            let n = stop_sessions(&id);
            println!("{}", if n > 0 { format!("stopped the session for {id} (worktree kept). Reopen: agent {}", id.replacen('/', " ", 1)) } else { format!("no running session for {id}") });
            Ok(0)
        }
        Some("rm") => rm(&dev, &args[1..]),
        Some(_) => launch(&dev, args),
        None => {
            println!("usage: agent <slug> <name> [--from <ref>] [--account <a> [--any-account]] [--issue-file <md>] [--no-claude] [--detach] [--prompt <text>|--prompt-file <md>] [--parent <delegate-id|none>] [--platform windows|wsl:<distro>] [ref…]");
            println!("       agent delegate <slug>   (the repo's delegator: a docs/research folder whose agent starts worktrees)");
            println!("       agent list [--repo <slug>] [--status <s>] [--json] | agent show <slug> <name>");
            println!("       agent tail <slug> <name> [n]                       the last n messages of its conversation");
            println!("       agent send <slug> <name> <text…> | --file <path>   (from inside a session, you approve it in VS Code first)");
            println!("       agent fresh [<slug> <name>] [--account <a>]        a new conversation that starts from the plan");
            println!("       agent stop [<slug> <name>] | agent rm <slug> <name> [--branch] [--force] [-y]");
            println!("       agent done | agent pr | agent ir | agent wip   (inside a worktree)");
            println!("       agent hold [<slug> <name>]   (park it: ends the session)");
            Ok(1)
        }
    }
}

fn rm(dev: &Path, args: &[String]) -> Result<i32> {
    let (mut del_branch, mut force, mut yes) = (false, false, false);
    let mut pos = vec![];
    for a in args {
        match a.as_str() {
            "--branch" | "-b" => del_branch = true,
            "--force" | "-f" => force = true,
            "--yes" | "-y" => yes = true,
            o if o.starts_with('-') => bail!("agent rm: unknown option '{o}'"),
            o => pos.push(o.to_string()),
        }
    }
    let [slug, name] = pos.as_slice() else { bail!("usage: agent rm <slug> <name> [--branch] [--force] [-y]") };
    let wtp = paths::worktree_root(dev, &format!("{slug}/{name}"));
    println!("About to remove:\n  worktree : {}{}", wtp.display(), if wtp.is_dir() { "" } else { "  (missing)" });
    if del_branch {
        println!("  branch   : {name} (force-deleted)");
    }
    if force {
        println!("  forcing  : uncommitted changes will be discarded");
    }
    if !yes && !confirm("Proceed?", false) {
        println!("aborted");
        return Ok(1);
    }
    let log = match Client::connect()? {
        // the daemon owns it: stops the session, releases its file watch, then removes
        Some(mut c) => match c.request(method::WORKTREE_REMOVE, json!({ "id": format!("{slug}/{name}"), "force": force, "branch": del_branch })) {
            Ok(v) => serde_json::from_value::<Vec<String>>(v["log"].clone()).unwrap_or_default(),
            Err(e) if older_daemon(&e) => {
                stop_sessions(&format!("{slug}/{name}"));
                wt::remove(dev, slug, name, force, del_branch)?
            }
            Err(e) => return Err(e),
        },
        None => wt::remove(dev, slug, name, force, del_branch)?,
    };
    for l in log {
        println!("{l}");
    }
    println!("done.");
    Ok(0)
}

/// A daemon started from an older wtd.exe (it keeps running across installs) doesn't know the newer
/// methods. It holds no file watches either, so doing the operation here is safe.
fn older_daemon(e: &anyhow::Error) -> bool {
    e.to_string().contains("unknown method")
}

pub fn archive_main(args: &[String]) -> Result<i32> {
    let dev = paths::dev_root()?;
    if args.first().map(String::as_str) == Some("--list") {
        let all: Vec<_> = crate::linked::list_archived(&dev).into_iter().map(|(s, n)| json!({ "slug": s, "name": n })).collect();
        return crate::settings::out(json!(all));
    }
    let (Some(slug), Some(name)) = (args.first(), args.get(1)) else { bail!("usage: archive <slug> <name> | --list") };
    let name = wt::resolve_name(&dev, slug, name)?;
    let arc = match Client::connect()? {
        Some(mut c) => match c.request(method::WORKTREE_ARCHIVE, json!({ "id": format!("{slug}/{name}") })) {
            Ok(v) => v["path"].as_str().unwrap_or("").to_string(),
            Err(e) if older_daemon(&e) => {
                stop_sessions(&format!("{slug}/{name}"));
                s(&wt::archive(&dev, slug, &name)?)
            }
            Err(e) => return Err(e),
        },
        None => s(&wt::archive(&dev, slug, &name)?),
    };
    println!("archived {slug}/{name} → {arc}\n  (branch, changes and reviews kept; reopen it with: agent {slug} {name})");
    Ok(0)
}

pub fn close_main() -> Result<i32> {
    let dev = paths::dev_root()?;
    let r = here(&dev)?;
    apply_status(&dev, &r, Event::SessionEnd, "sessionend")?;
    println!("closing the session for {} (worktree kept)", r.id);
    stop_sessions(&r.id);
    Ok(0)
}

// --- launch -----------------------------------------------------------------------------------------

struct Account {
    /// Recorded binding for this session: `default`, `<name>`, or `codex:<name>`.
    label: String,
    /// Some(dir) = CLAUDE_CONFIG_DIR for a named Claude account.
    claude_dir: Option<PathBuf>,
    /// Some(dir) = CODEX_HOME: this session runs codex.
    codex_home: Option<PathBuf>,
}

/// --account flag > this session's binding > the `dev` role > the default Claude login.
fn resolve_account(dev: &Path, flag: Option<&str>, session: &str) -> Result<Account> {
    let home = paths::home_dir()?;
    let key = session_key(session);
    let bound = wt::read_state(dev, "session-accounts", &key);
    let role = crate::settings::read_roles(&home).get("dev").cloned(); // provider:name
    let cand: Option<String> = flag.map(String::from).or(bound.clone()).or_else(|| role.clone());
    let cand = cand.unwrap_or_else(|| "default".into());
    let cand = cand.strip_prefix("claude:").unwrap_or(&cand).to_string();
    if let Some(name) = cand.strip_prefix("codex:") {
        let dir = if name == "default" { home.join(".codex") } else { home.join(".codex-accounts").join(name) };
        if name != "default" && !dir.is_dir() {
            bail!("no Codex account '{name}' (add it in Settings → Accounts)");
        }
        if crate::settings::which("codex").is_none() {
            bail!("the Codex CLI isn't installed (npm i -g @openai/codex)");
        }
        return Ok(Account { label: format!("codex:{name}"), claude_dir: None, codex_home: Some(dir) });
    }
    if cand == "default" {
        return Ok(Account { label: "default".into(), claude_dir: None, codex_home: None });
    }
    let dir = home.join(".claude-accounts").join(&cand);
    if !dir.is_dir() {
        if flag.is_some() {
            bail!("no Claude account '{cand}' (add it in Settings → Accounts)");
        }
        eprintln!("note: account '{cand}' is gone; using the default login");
        wt::forget_state(dev, "session-accounts", &key);
        return Ok(Account { label: "default".into(), claude_dir: None, codex_home: None });
    }
    Ok(Account { label: cand, claude_dir: Some(dir), codex_home: None })
}

/// ~/.claude/projects/<cwd, non-alphanumerics → '-'>/<id>.jsonl — where Claude keeps a transcript.
pub(crate) fn transcript(config_dir: &Path, cwd: &Path, id: &str) -> PathBuf {
    let enc: String = cwd.to_string_lossy().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    config_dir.join("projects").join(enc).join(format!("{id}.jsonl"))
}

/// Claude only finds a conversation under the login it runs as. When another login holds a newer copy of
/// this one, bring it (and its side folder) to `to`; the original stays put. → whether anything was copied
pub(crate) fn carry_transcript(home: &Path, cwd: &Path, id: &str, to: &Path) -> std::io::Result<bool> {
    let modified = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    let Some(src) = crate::fleet::logins(home, "claude").iter().map(|d| transcript(d, cwd, id)).filter(|p| p.is_file()).max_by_key(|p| modified(p)) else {
        return Ok(false);
    };
    let dst = transcript(to, cwd, id);
    // `>=`: also the same file, reached through a linked folder
    if dst.is_file() && modified(&dst) >= modified(&src) {
        return Ok(false);
    }
    std::fs::create_dir_all(dst.parent().unwrap())?;
    std::fs::copy(&src, &dst)?;
    let side = src.with_extension("");
    if side.is_dir() {
        copy_dir(&side, &dst.with_extension(""))?;
    }
    Ok(true)
}

pub(crate) fn carry_or_warn(home: &Path, cwd: &Path, id: &str, to: &Path) {
    match carry_transcript(home, cwd, id, to) {
        Ok(true) => println!("brought the conversation over to this account"),
        Ok(false) => {}
        Err(e) => eprintln!("warning: couldn't bring the conversation over to this account: {e}"),
    }
}

pub fn uuid4() -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut b = [0u8; 16];
    for (i, chunk) in b.chunks_mut(8).enumerate() {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos());
        h.write_usize(i ^ std::process::id() as usize);
        chunk.copy_from_slice(&h.finish().to_le_bytes());
    }
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let x: String = b.iter().map(|v| format!("{v:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &x[0..8], &x[8..12], &x[12..16], &x[16..20], &x[20..32])
}

/// Claude's args for this session: `--resume <id>` once its transcript exists, else `--session-id <id>`
/// (minting a durable id on first open) — so reopening a worktree continues its conversation.
fn claude_session_args(dev: &Path, key: &str, cwd: &Path, config_dir: &Path) -> Result<Vec<String>> {
    let id = match wt::read_state(dev, "session-ids", key) {
        Some(id) => id,
        None => {
            let id = uuid4();
            wt::write_state(dev, "session-ids", key, &id)?;
            id
        }
    };
    Ok(if transcript(config_dir, cwd, &id).is_file() { vec!["--resume".into(), id] } else { vec!["--session-id".into(), id] })
}

/// [`copy_dir`] for top-level entries `to` doesn't have.
fn copy_missing(from: &Path, to: &Path) -> std::io::Result<()> {
    for e in std::fs::read_dir(from)?.flatten().filter(|e| e.path().is_dir() && !to.join(e.file_name()).exists()) {
        copy_dir(&e.path(), &to.join(e.file_name()))?;
    }
    Ok(())
}

/// Take back the `/plan` skill older versions put in worktrees: it kept a second, HTML copy of the plan.
/// Someone's own skill of that name stays.
pub(crate) fn retire_plan_skill(wt: &Path) {
    let dir = wt.join(".claude").join("skills").join("plan");
    if std::fs::read_to_string(dir.join("SKILL.md")).is_ok_and(|t| t.contains("cp .claude/skills/plan/references/plan.html")) {
        let _ = std::fs::remove_dir_all(dir);
    }
}

pub(crate) fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)?.flatten() {
        let (src, dst) = (e.path(), to.join(e.file_name()));
        if src.is_dir() {
            copy_dir(&src, &dst)?;
        } else {
            std::fs::copy(&src, &dst)?;
        }
    }
    Ok(())
}

fn add_excludes(exclude: &Path) -> Result<()> {
    std::fs::create_dir_all(exclude.parent().unwrap())?;
    let mut text = std::fs::read_to_string(exclude).unwrap_or_default();
    let before = text.len();
    for ign in crate::repos::WORKTREE_LOCAL {
        if !text.lines().any(|l| l.trim() == *ign) {
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str(ign);
            text.push('\n');
        }
    }
    if text.len() != before {
        std::fs::write(exclude, text)?;
    }
    Ok(())
}

/// Insert the work item into CLAUDE.md's "Context / scope" placeholder.
pub(crate) fn seed_issue(wtp: &Path, issue: &Path) -> Result<()> {
    let body = std::fs::read_to_string(issue)?;
    let p = wtp.join("CLAUDE.md");
    let text = std::fs::read_to_string(&p)?;
    let marker = "<!-- What this worktree is for. Fill in per task. -->";
    let new = if text.contains(marker) { text.replacen(marker, body.trim_end(), 1) } else { format!("{text}\n## Context / scope\n\n{body}") };
    std::fs::write(&p, new)?;
    std::fs::create_dir_all(wtp.join(".claude"))?;
    std::fs::copy(issue, wtp.join(".claude").join("issue.md"))?;
    Ok(())
}

/// Announce read-only reference checkouts in CLAUDE.md (additive across runs).
pub(crate) fn announce_refs(wtp: &Path, refs: &[(String, PathBuf)]) -> Result<()> {
    let p = wtp.join("CLAUDE.md");
    let text = std::fs::read_to_string(&p).unwrap_or_default();
    let (begin, end) = ("<!-- BEGIN agent-references -->", "<!-- END agent-references -->");
    let mut entries: std::collections::BTreeMap<String, String> = Default::default();
    let mut kept = String::new();
    let mut inside = false;
    for line in text.lines() {
        if line.trim() == begin {
            inside = true;
            continue;
        }
        if line.trim() == end {
            inside = false;
            continue;
        }
        if inside {
            if let Some(rest) = line.strip_prefix("- **") {
                if let Some((label, path)) = rest.split_once("** → `") {
                    entries.insert(label.to_string(), path.trim_end_matches('`').to_string());
                }
            }
        } else {
            kept.push_str(line);
            kept.push('\n');
        }
    }
    for (label, path) in refs {
        entries.insert(label.clone(), s(path));
    }
    kept.push_str(&format!("\n{begin}\n## Reference repos/branches (read-only context)\n\nThe repo@branch checkouts below are available READ-ONLY for cross-repo context. Read / grep / glob them freely; do NOT edit them:\n\n"));
    for (l, p) in &entries {
        kept.push_str(&format!("- **{l}** → `{p}`\n"));
    }
    kept.push_str(end);
    kept.push('\n');
    std::fs::write(&p, kept)?;
    Ok(())
}

/// Check out branch `name` at `wtp`: the local branch, else origin's (tracking it), else a new branch off
/// `from` (or the default branch). A new branch never tracks its base — a bare `git push` would target
/// the base; `push.autoSetupRemote` (set by `repos::prepare`) gives it `origin/<name>` on the first push.
fn add_worktree(bare: &Path, slug: &str, name: &str, wtp: &Path, from: Option<&str>, repo_base: Option<&str>) -> Result<()> {
    let (bs, ws) = (s(bare), s(wtp));
    if gitx::ref_exists(bare, &format!("refs/heads/{name}")) {
        if from.is_some() {
            println!("note: local branch '{name}' already exists; ignoring --from");
        }
        return gitx::run(&["-C", &bs, "worktree", "add", &ws, name]);
    }
    if gitx::ref_exists(bare, &format!("refs/remotes/origin/{name}")) {
        if from.is_some() {
            println!("note: origin/{name} already exists; ignoring --from");
        }
        return gitx::run(&["-C", &bs, "worktree", "add", "--track", "-b", name, &ws, &format!("origin/{name}")]);
    }
    let base = match from {
        Some(f) if gitx::ref_exists(bare, &format!("refs/remotes/origin/{f}")) => format!("origin/{f}"),
        Some(f) if gitx::ref_exists(bare, f) => f.to_string(),
        Some(f) => bail!("--from ref '{f}' not found in '{slug}' (tried origin/{f} and {f})"),
        None if repo_base.is_some_and(|b| gitx::ref_exists(bare, &format!("refs/remotes/origin/{b}"))) => format!("origin/{}", repo_base.unwrap()),
        None if gitx::has_origin(bare) => format!("origin/{}", gitx::default_branch(bare)),
        None => gitx::default_branch(bare),
    };
    gitx::run(&["-C", &bs, "worktree", "add", "--no-track", &ws, "-b", name, &base])
}

fn parse_platform(s: &str) -> Result<Platform> {
    s.parse().map_err(|e: String| anyhow::anyhow!("--platform {e}"))
}

fn launch(dev: &Path, args: &[String]) -> Result<i32> {
    watched();
    let (mut from, mut account, mut issue, mut ticket) = (None::<String>, None::<String>, None::<PathBuf>, None::<String>);
    let mut launch_agent = std::env::var_os("AGENT_NO_CLAUDE").is_none();
    let mut pmode = std::env::var("AGENT_PERMISSION_MODE").unwrap_or_else(|_| "auto".into());
    let (mut detach, mut prompt, mut parent) = (false, None::<String>, None::<String>);
    let mut any_account = false;
    let mut platform = None::<Platform>;
    let mut item = None::<String>;
    let mut pos: Vec<String> = vec![];
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        let val = |i: usize| args.get(i + 1).cloned().with_context(|| format!("{a} needs a value"));
        match a {
            "--from" => { from = Some(val(i)?); i += 2; }
            "--account" | "-a" => { account = Some(val(i)?); i += 2; }
            "--issue-file" => { issue = Some(paths::normalize(&val(i)?)); i += 2; }
            "--ticket" => { ticket = Some(val(i)?); i += 2; }
            "--mode" => { pmode = val(i)?; i += 2; }
            "--project-item" => { item = Some(val(i)?); i += 2; }
            "--no-auto" => { pmode = "default".into(); i += 1; }
            "--no-claude" => { launch_agent = false; i += 1; }
            "--detach" => { detach = true; i += 1; }
            "--any-account" => { any_account = true; i += 1; }
            "--prompt" => { prompt = Some(val(i)?); i += 2; }
            "--parent" => { parent = Some(val(i)?); i += 2; }
            "--platform" => { platform = Some(parse_platform(&val(i)?)?); i += 2; }
            _ if a.starts_with("--platform=") => { platform = Some(parse_platform(&a[11..])?); i += 1; }
            "--prompt-file" => { prompt = Some(std::fs::read_to_string(paths::normalize(&val(i)?))?); i += 2; }
            _ if a.starts_with("--from=") => { from = Some(a[7..].into()); i += 1; }
            _ if a.starts_with("--account=") => { account = Some(a[10..].into()); i += 1; }
            _ => { pos.push(a.to_string()); i += 1; }
        }
    }
    let (Some(slug), Some(name)) = (pos.first().cloned(), pos.get(1).cloned()) else { bail!("usage: agent <slug> <name> [options] [ref…]") };
    let ref_tokens = pos[2..].to_vec();
    let started_from = delegator_of(dev, std::env::var("WTD_WORKTREE").ok().as_deref(), &std::env::current_dir()?);
    let id = format!("{slug}/{name}");
    let caller = crate::fleet::caller();
    // an agent's shell has no terminal to show the session in
    detach |= launch_agent && caller.is_some() && !std::io::stdin().is_terminal();
    let (message, prompt) = route_prompt(prompt, launch_agent, || crate::fleet::is_live(&id));
    if let Some(m) = &message {
        println!("{}", crate::fleet::send(dev, &id, m)?);
    }
    let given = prompt.clone();
    // a leading dash would read as an option
    let prompt = prompt.map(|p| if p.starts_with('-') { format!(" {p}") } else { p });
    let platform = platforms::choose(platforms::existing_platform(dev, &id), platform, &id, || platforms::resolve_for(dev, &slug, None))?;
    if platform != Platform::host() && !platform.is_wsl() {
        bail!("this machine is '{}', not '{platform}'", Platform::host());
    }
    if platform == Platform::host() && !paths::repo_less(&slug) {
        if let Some((d, _)) = crate::repos::find(dev, &slug).and_then(|r| r.wsl()) {
            bail!("'{slug}' is a clone inside {d}, so its worktrees run there: use --platform wsl:{d}");
        }
    }
    if let Platform::Wsl(distro) = &platform {
        if cfg!(unix) {
            bail!("already on Linux: drop --platform {platform}");
        }
        if paths::repo_less(&slug) {
            bail!("planning agents and delegators run on this machine (drop --platform {platform})");
        }
        if crate::identity::configured(dev) {
            eprintln!("note: git identities aren't enforced for worktrees inside a distro");
        }
        let o = wsl_backend::launch::Opts {
            slug, name, from, account, issue, ticket, launch_agent, pmode, detach, prompt, parent, ref_tokens, started_from, caller,
        };
        return wsl_backend::launch::launch(dev, distro, o);
    }
    let is_delegate = slug == paths::DELEGATE;
    let repo_less = paths::repo_less(&slug);
    // a delegator's name is the repo it delegates for
    let delegated = if is_delegate { Some(crate::repos::require(dev, &name)?) } else { None };
    let repo = if repo_less { None } else { Some(crate::repos::require(dev, &slug)?) };
    let bare = repo.as_ref().map(|r| r.path.clone());
    let mut wtp = paths::worktree_path(dev, &id);
    let session = session_name(&slug, &name);
    let key = session_key(&session);

    // archived? offer to bring it back instead of creating a new one
    if let Some((_, arc)) = (!wtp.exists()).then(|| crate::linked::archived(dev, &slug, &name)).flatten() {
        println!("An archived worktree for '{name}' exists at {}", arc.display());
        if !confirm("Reopen it (move it back into the active worktrees)?", true) {
            println!("left it archived.");
            return Ok(1);
        }
        wtp = crate::linked::restore(dev, &slug, &name)?;
        println!("reopened from the archive → {}", wtp.display());
    }
    // another install's worktree: used in place, sharing its conversation, leaving its own setup alone
    let linked = crate::linked::is_linked(dev, &id);
    if linked {
        if let Some(pid) = crate::linked::open_elsewhere(dev, &wtp) {
            bail!("{id} is already open outside this install (Claude, pid {pid}). Close it there first, then open it here");
        }
        crate::linked::import(dev, &wtp, &key)?;
    }
    if wtp.exists() && statusfile::read(&wtp).status == wtd_core::status::Status::Hold {
        let r = paths::WtRef { id: id.clone(), root: wtp.clone() };
        apply_status(dev, &r, Event::Wip, "wip")?;
        apply_status(dev, &r, Event::SessionEnd, "sessionend")?;
    }
    // whose repo this is (`wtd identity`): its git email, gh login and Claude account, and no one else's
    let own = repo.as_ref().or(delegated.as_ref());
    let me = crate::identity::session::owner_of(dev, own)?;
    let account = account.or_else(|| crate::identity::session::default_account(dev, me.as_ref(), &key));
    let acct = resolve_account(dev, account.as_deref(), &session)?;
    if launch_agent {
        crate::identity::session::confirm_account(dev, me.as_ref(), &id, &key, &acct.label, any_account)?;
    }
    crate::identity::session::enter(dev, own, me.as_ref())?;

    let created = !wtp.exists();
    if !wtp.exists() {
        if repo_less {
            std::fs::create_dir_all(&wtp)?;
            gitx::run(&["-C", &s(&wtp), "init", "-q"])?;
            let _ = gitx::ok(&["-C", &s(&wtp), "symbolic-ref", "HEAD", "refs/heads/main"]);
            if is_delegate {
                for d in ["docs", "research", "notes/tasks"] {
                    std::fs::create_dir_all(wtp.join(d))?;
                }
                let tmpl = std::fs::read_to_string(paths::asset_in(dev, "templates/DELEGATOR.md"))
                    .unwrap_or_else(|_| include_str!("../../../../.wtd/templates/DELEGATOR.md").to_string());
                std::fs::write(wtp.join("CLAUDE.md"), tmpl.replace("__SLUG__", &name))?;
            }
        } else {
            let b = bare.as_ref().unwrap();
            let bs = s(b);
            if gitx::has_origin(b) {
                let _ = gitx::run(&["-C", &bs, "fetch", "origin"]);
            }
            std::fs::create_dir_all(wtp.parent().unwrap())?;
            add_worktree(b, &slug, &name, &wtp, from.as_deref(), crate::repos::base(dev, &slug).as_deref())?;
        }
        std::fs::create_dir_all(wtp.join(".claude").join("plans"))?;
        if !wtp.join("CLAUDE.md").exists() {
            std::fs::copy(paths::asset_in(dev, "templates/CLAUDE.md"), wtp.join("CLAUDE.md"))?;
        }
        if let Some(f) = issue.as_ref().filter(|f| f.is_file()) {
            seed_issue(&wtp, f)?;
            println!("seeded the work item into CLAUDE.md (Context / scope)");
        }
        // host-local env files (e.g. .env) stashed under .wtd/env/<slug>/, copied only when absent
        let envsrc = crate::linked::local(dev, &format!("env/{slug}"));
        if envsrc.is_dir() {
            seed_env(&envsrc, &envsrc, &wtp)?;
        }
        if repo_less {
            add_excludes(&wtp.join(".git").join("info").join("exclude"))?;
        }
    }

    // per-repo git setup (ignore rules, commit-msg + guardrail hooks) — idempotent, so repos found in
    // the repos folder get it on first use and existing ones pick up changes
    if let Some(r) = &repo {
        if let Err(e) = crate::repos::prepare(dev, r) {
            eprintln!("warning: repo setup for '{slug}': {e:#}");
        }
    }
    // template skills refresh on every open, so new/updated skills reach existing worktrees
    let skills = paths::asset_in(dev, "templates/.claude/skills");
    if skills.is_dir() && linked {
        let _ = copy_missing(&skills, &wtp.join(".claude").join("skills"));
        crate::custom::codex_skills(&skills, &wtp);
    } else if skills.is_dir() {
        let _ = copy_dir(&skills, &wtp.join(".claude").join("skills"));
    }
    if !linked {
        retire_plan_skill(&wtp);
    }
    // your own skills / CLAUDE.md additions / hooks (.wtd/custom), global and for this repo
    match if linked { Ok(vec![]) } else { crate::custom::apply(dev, &slug, &wtp, created) } {
        Ok(log) => log.iter().for_each(|l| println!("{l}")),
        Err(e) => eprintln!("warning: customizations: {e:#}"),
    }
    if !linked {
        if let Err(e) = crate::frontend::ensure_zed_task(&wtp, &slug, &name) {
            eprintln!("warning: zed task: {e:#}");
        }
    }
    // the linked ticket: link it (New Session passes the picked issue), then refresh github-issue-spec.md
    if let (Some(spec), false) = (&ticket, repo_less) {
        match crate::ticket::parse_spec(dev, &slug, spec) {
            Ok((repo, n)) => crate::ticket::link(dev, &id, &repo, n)?,
            Err(e) => eprintln!("warning: --ticket {spec}: {e:#}"),
        }
    }
    if !repo_less {
        crate::ticket::sync_at_launch(dev, &id);
    }
    // the delegator reads the repo through a read-only checkout of its default branch, fresh each open
    if let Some(r) = &delegated {
        let br = gitx::default_branch(&r.path);
        match gitx::ensure_ref(dev, &name, &br) {
            Ok(p) => announce_refs(&wtp, &[(format!("{name}@{br}"), p)])?,
            Err(e) => eprintln!("warning: read-only checkout of {name}@{br}: {e:#}"),
        }
    }
    if !repo_less && wt::merge_repo_hooks(dev, &slug, &wtp)? {
        println!("wired repo hooks for '{slug}' into .claude/settings.json");
    }
    if !ref_tokens.is_empty() {
        let mut found = vec![];
        for t in &ref_tokens {
            let (rs, rb) = gitx::parse_ref_token(dev, t);
            match gitx::ensure_ref(dev, &rs, &rb) {
                Ok(p) => found.push((format!("{rs}@{rb}"), p)),
                Err(e) => eprintln!("warning: skipping reference '{t}': {e:#}"),
            }
        }
        if !found.is_empty() {
            announce_refs(&wtp, &found)?;
            println!("references announced in CLAUDE.md: {}", found.iter().map(|(l, _)| l.as_str()).collect::<Vec<_>>().join(", "));
        }
    }
    wt::write_state(dev, "session-accounts", &key, &acct.label)?;
    match parent.as_deref() {
        Some("none") => record_parent(&id, None),
        Some(p) => record_parent(&id, Some(p)),
        None if created && !is_delegate => {
            if let Some(p) = &started_from {
                record_parent(&id, Some(p));
            }
        }
        None => {}
    }

    if let (Some(i), false) = (&item, repo_less) {
        std::fs::write(wtp.join(crate::boards::ITEM), format!("{i}\n"))?;
    }
    if let Some(from) = std::env::var("WTD_WORKTREE").ok().filter(|f| created && !repo_less && f != &id) {
        if crate::boards::inherit(dev, &from, &id).unwrap_or(false) {
            println!("linked to the same ticket as {from}");
        }
    }

    std::env::set_current_dir(&wtp)?;
    if !launch_agent {
        println!("worktree ready: {}", wtp.display());
        return Ok(0);
    }
    if let Some(w) = acct.codex_home.as_deref().and_then(crate::codex::version_skew) {
        eprintln!("{w}");
    }
    if acct.label != "default" {
        println!("session '{session}' → account '{}'", acct.label);
    }
    // the session's environment: whichever login it runs under, plus our own commands on PATH
    std::env::remove_var("CLAUDE_CONFIG_DIR");
    if let Some(d) = &acct.claude_dir {
        std::env::set_var("CLAUDE_CONFIG_DIR", d);
    }
    if let Some(h) = &acct.codex_home {
        std::env::set_var("CODEX_HOME", h);
    }
    if let Some(d) = repo.as_ref().and_then(|r| crate::settings::url_owner(&r.url)).and_then(|o| crate::settings::explicit_gh_dir(dev, o)) {
        std::env::set_var("GH_CONFIG_DIR", d);
    }
    std::env::set_var("WTD_SESSION", &session);
    std::env::set_var("WTD_WORKTREE", &id);
    // custom tools (.wtd/custom/tools, …/repos/<slug>/tools) on the session's PATH
    let mut tools = crate::custom::tool_dirs(dev, &slug);
    if crate::isolated::name(dev).is_some() {
        tools.push(crate::isolated::commands_dir(dev));
    }
    if !tools.is_empty() {
        let cur = std::env::var_os("PATH").unwrap_or_default();
        let joined = std::env::join_paths(tools.iter().cloned().chain(std::env::split_paths(&cur)))?;
        std::env::set_var("PATH", joined);
    }
    // an `account switch` that couldn't carry the conversation over: start fresh, seeded with its brief
    let handoff = wt::read_state(dev, crate::handoff::PENDING, &key).map(PathBuf::from).filter(|p| p.is_file());
    wt::forget_state(dev, crate::handoff::PENDING, &key);
    let fresh = handoff.is_some();
    // a worker started in the background by a delegator gets going on its brief without being asked
    let prompt = prompt.or_else(|| (detach && issue.is_some() && !watched()).then(|| WORKER_PROMPT.to_string()));
    let seed = handoff.as_ref().map(|p| crate::handoff::prompt(p)).or(prompt);
    let host_args: Vec<String> = if acct.codex_home.is_some() {
        let mark = format!("{key}.codex");
        let resume = wt::read_state(dev, "session-ids", &mark).is_some() || wt::state(dev, "session-ids").join(&mark).exists();
        wt::write_state(dev, "session-ids", &mark, "codex")?;
        let mut v = vec!["codex".to_string()];
        v.extend(crate::codex::mode_args(&pmode));
        if crate::isolated::name(dev).is_some() {
            v.extend(crate::codex::KEEP_PATH.map(String::from));
        }
        if resume && !fresh {
            v.extend(["resume".into(), "--last".into()]);
        }
        v.extend(seed);
        v
    } else {
        let cfg = acct.claude_dir.clone().unwrap_or(paths::home_dir()?.join(".claude"));
        set_subagent_model();
        let mut v = vec!["claude".to_string()];
        v.extend(crate::isolated::claude_args(dev, &cfg)?);
        v.extend(["--permission-mode".to_string(), pmode]);
        if fresh {
            let id = uuid4();
            wt::write_state(dev, "session-ids", &key, &id)?;
            v.extend(["--session-id".into(), id]);
        } else {
            if let Some(id) = wt::read_state(dev, "session-ids", &key) {
                carry_or_warn(&paths::home_dir()?, &wtp, &id, &cfg);
            }
            v.extend(claude_session_args(dev, &key, &wtp, &cfg)?);
        }
        v.extend(seed);
        v
    };
    crate::linked::export(dev, &id, &key)?;
    let mut hargs = vec!["--kind".to_string(), "agent".into(), "--account".into(), acct.label.clone(), "--".into()];
    hargs.extend(host_args);
    if detach {
        if crate::attach::host_detached(&hargs, caller.as_deref())?["created"] == false {
            println!("{id} is already running");
            // it opened since we looked: the prompt can only go in as a message now
            if let Some(p) = &given {
                println!("{}", crate::fleet::send(dev, &id, p)?);
            }
            return Ok(0);
        }
        println!("started {id} in the background (open it from the roster, or `wtd attach {id}`)");
        return Ok(0);
    }
    crate::attach::host_main(&hargs)
}

/// Where `--prompt` goes: `(message, first prompt)`. An open session gets it as a message (through the
/// user's approval when an agent runs this); otherwise the session this starts or resumes takes it as its
/// first prompt, and nothing is queued.
fn route_prompt(prompt: Option<String>, launch_agent: bool, live: impl FnOnce() -> bool) -> (Option<String>, Option<String>) {
    match prompt {
        Some(p) if launch_agent && live() => (Some(p), None),
        p => (None, p),
    }
}

fn set_subagent_model() {
    for (k, v) in crate::session_env::subagent_vars() {
        std::env::set_var(k, v);
    }
}

/// The delegator `agent` is being run from. `WTD_WORKTREE` (set on every session `agent` launches,
/// inherited by its tool calls) wins, since the agent may have `cd`'d elsewhere; without it, the cwd
/// covers delegator sessions started before the variable existed.
pub(crate) fn delegator_of(dev: &Path, session_wt: Option<&str>, cwd: &Path) -> Option<String> {
    let id = match session_wt.filter(|s| !s.is_empty()) {
        Some(id) => id.to_string(),
        None => paths::resolve_worktree(dev, cwd)?.id,
    };
    paths::is_delegate_id(&id).then_some(id)
}

/// Best effort: a worktree that can't be nested still opens.
pub(crate) fn record_parent(id: &str, parent: Option<&str>) {
    let res = match Client::connect() {
        Ok(Some(mut c)) => c.request(method::WORKTREE_PARENT, json!({ "worktree": id, "parent": parent })).map(|_| ()),
        Ok(None) => Err(anyhow::anyhow!("the daemon isn't running")),
        Err(e) => Err(e),
    };
    match (res, parent) {
        (Ok(()), Some(p)) => println!("nested {id} under {p}"),
        (Ok(()), None) => println!("{id} is no longer nested"),
        (Err(e), _) => eprintln!("warning: couldn't record {id}'s delegator ({e:#}); set it later with: wtd worktree parent {id} {}", parent.unwrap_or("none")),
    }
}

/// Set by a peer whose terminal opens this session as soon as it's up: started detached, but not a
/// background worker.
pub(crate) const WATCHED: &str = "WTD_WATCHED";

/// Read once and taken out of the environment, so the session doesn't inherit it.
pub(crate) fn watched() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var_os(WATCHED).is_some();
        std::env::remove_var(WATCHED);
        on
    })
}

pub(crate) const WORKER_PROMPT: &str = "Your task is in CLAUDE.md under Context / scope (also .claude/issue.md).     Write your active plan, then start the work.";

pub(crate) fn seed_env(root: &Path, dir: &Path, wtp: &Path) -> Result<()> {
    for e in std::fs::read_dir(dir)?.flatten() {
        let p = e.path();
        if p.is_dir() {
            seed_env(root, &p, wtp)?;
        } else {
            let rel = p.strip_prefix(root).unwrap();
            let dest = wtp.join(rel);
            if !dest.exists() {
                std::fs::create_dir_all(dest.parent().unwrap())?;
                std::fs::copy(&p, &dest)?;
                println!("seeded env: {}", rel.display());
            }
        }
    }
    Ok(())
}

// --- the fleet assistant -----------------------------------------------------------------------------

const ASSISTANT_PROMPT: &str = "You are the worktree-dev fleet assistant. You run in the worktree-dev base directory and help the
user manage their parallel agent worktrees — you do NOT write feature code inside individual worktrees
(each has its own session for that); you orchestrate the fleet.

Use the worktree-dev commands to do real work (don't just describe them):
- agent <slug> <name> [--from <ref>] [--account <a>]  — open/create a worktree session
- agent list | agent show|tail <slug> <name> — what each session is doing and last said
- agent send <slug> <name> <text> — propose instructions for it (the user approves them in VS Code)
- agent stop <slug> <name> | agent rm <slug> <name> [--branch] [--force]
- archive <slug> <name> — shelve a worktree;  ref add/ls/rm — read-only cross-repo context
- review <slug> <name> [--main] — the separate pre-push reviewer (only when asked)
- ask <slug>[@<branch>] [question] — grounded per-repo Q&A
- wtd ls | wtd group … | wtd issues ls <slug> | account ls | tokens
The wtd MCP tools (fleet_list, fleet_get) show every worktree's state.
Be concise and act directly. Never start a review on your own — only when the user explicitly asks.";

pub fn assistant_main(args: &[String]) -> Result<i32> {
    let dev = paths::dev_root()?;
    let home = paths::home_dir()?;
    let mut account = std::env::var("ASSISTANT_ACCOUNT").ok().filter(|s| !s.is_empty());
    let mut pmode = "auto".to_string();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--account" | "-a" => { account = args.get(i + 1).cloned(); i += 2; }
            "--mode" => { pmode = args.get(i + 1).cloned().unwrap_or(pmode); i += 2; }
            _ => i += 1,
        }
    }
    let role = crate::settings::read_roles(&home).get("assistant").cloned().and_then(|r| r.strip_prefix("claude:").map(String::from));
    let account = account.or(role).filter(|a| a != "default");
    std::env::remove_var("CLAUDE_CONFIG_DIR");
    let cfg = match &account {
        Some(a) => {
            let d = home.join(".claude-accounts").join(a);
            if !d.is_dir() {
                bail!("no Claude account '{a}' (add it in Settings → Accounts)");
            }
            std::env::set_var("CLAUDE_CONFIG_DIR", &d);
            d
        }
        None => home.join(".claude"),
    };
    std::env::set_current_dir(&dev)?;
    crate::identity::session::enter(&dev, None, None)?; // it works across repos: each keeps its own git email
    set_subagent_model();
    std::env::set_var("WTD_SESSION", "assistant");
    std::env::set_var("WTD_WORKTREE", wtd_core::model::DEV_ID);
    let mut hargs = vec!["--kind".to_string(), "assistant".into(), "--account".into(), account.clone().unwrap_or_else(|| "default".into()), "--".into(),
        "claude".into()];
    hargs.extend(crate::isolated::claude_args(&dev, &cfg)?);
    hargs.extend(["--permission-mode".to_string(), pmode, "--append-system-prompt".into(), ASSISTANT_PROMPT.into()]);
    hargs.extend(claude_session_args(&dev, "assistant", &dev, &cfg)?);
    crate::attach::host_main(&hargs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_prompt_is_a_message_only_for_an_open_session() {
        let p = || Some("x".to_string());
        assert_eq!(route_prompt(p(), true, || false), (None, p()), "starts or resumes the session with it");
        assert_eq!(route_prompt(p(), true, || true), (p(), None));
        assert_eq!(route_prompt(p(), false, || panic!("no session to ask about")), (None, p()));
        assert_eq!(route_prompt(None, true, || panic!("nothing to route")), (None, None));
    }

    #[test]
    fn retires_only_the_shipped_plan_skill() {
        let t = std::env::temp_dir().join(format!("wtd-retire-{}", std::process::id()));
        let dir = t.join(".claude/skills/plan");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), "my own planning skill").unwrap();
        retire_plan_skill(&t);
        assert!(dir.is_dir());
        std::fs::write(dir.join("SKILL.md"), "```\ncp .claude/skills/plan/references/plan.html .claude/plans/active-plan.html\n```").unwrap();
        retire_plan_skill(&t);
        assert!(!dir.exists());
        std::fs::remove_dir_all(&t).ok();
    }

    #[test]
    fn uuid_shape() {
        let u = uuid4();
        assert_eq!(u.len(), 36);
        assert_eq!(&u[14..15], "4");
        assert_ne!(uuid4(), uuid4());
    }

    #[test]
    fn delegator_from_env_then_cwd() {
        let t = std::env::temp_dir().join(format!("wtd-delegator-{}", std::process::id()));
        let (del, wk) = (paths::worktree_path(&t, "delegate/luop"), paths::worktree_path(&t, "luop/feat/x"));
        for d in [&del, &wk] {
            std::fs::create_dir_all(d.join("docs")).unwrap();
            std::fs::write(d.join(".git"), "gitdir: x").unwrap();
        }
        assert_eq!(delegator_of(&t, Some("delegate/luop"), &wk).as_deref(), Some("delegate/luop"));
        // the env names a non-delegator session: don't fall back to the cwd
        assert_eq!(delegator_of(&t, Some("luop/feat/x"), &del.join("docs")), None);
        assert_eq!(delegator_of(&t, None, &del.join("docs")).as_deref(), Some("delegate/luop"));
        assert_eq!(delegator_of(&t, Some(""), &del).as_deref(), Some("delegate/luop"));
        assert_eq!(delegator_of(&t, None, &wk), None);
        assert_eq!(delegator_of(&t, None, Path::new(r"C:\elsewhere")), None);
        std::fs::remove_dir_all(&t).ok();
    }

    #[test]
    fn new_branch_does_not_track_its_base() {
        let t = std::env::temp_dir().join(format!("wtd-notrack-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        let (src, bare) = (t.join("src"), t.join("bare"));
        let g = |args: &[&str]| gitx::run(args).unwrap();
        g(&["init", "-q", "-b", "main", &s(&src)]);
        g(&["-C", &s(&src), "-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "init"]);
        g(&["init", "-q", "--bare", &s(&bare)]);
        g(&["-C", &s(&bare), "remote", "add", "origin", &s(&src)]);
        g(&["-C", &s(&bare), "fetch", "-q", "origin"]);

        add_worktree(&bare, "x", "fix/a", &t.join("a"), Some("main"), None).unwrap();
        assert!(gitx::out(&["-C", &s(&bare), "config", "branch.fix/a.merge"]).is_err(), "new branch tracks its base");
        assert_eq!(gitx::out(&["-C", &s(&t.join("a")), "branch", "--show-current"]).unwrap(), "fix/a");

        // a branch that already exists on origin still tracks it
        g(&["-C", &s(&src), "branch", "feat/b"]);
        g(&["-C", &s(&bare), "fetch", "-q", "origin"]);
        add_worktree(&bare, "x", "feat/b", &t.join("b"), None, None).unwrap();
        assert_eq!(gitx::out(&["-C", &s(&bare), "config", "branch.feat/b.merge"]).unwrap(), "refs/heads/feat/b");
        std::fs::remove_dir_all(&t).ok();
    }

    #[test]
    fn a_conversation_follows_its_session_to_another_account() {
        let home = std::env::temp_dir().join(format!("wtd-carry-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let (cwd, a, b) = (Path::new("/w/app/x"), home.join(".claude"), home.join(".claude-accounts/alt"));
        let (ta, tb) = (transcript(&a, cwd, "id1"), transcript(&b, cwd, "id1"));
        std::fs::create_dir_all(&b).unwrap();
        assert!(!carry_transcript(&home, cwd, "id1", &b).unwrap(), "no conversation yet");
        std::fs::create_dir_all(ta.with_extension("").join("subagents")).unwrap();
        std::fs::write(&ta, "one").unwrap();
        std::fs::write(ta.with_extension("").join("subagents/s.jsonl"), "side").unwrap();
        assert!(!carry_transcript(&home, cwd, "id1", &a).unwrap(), "already there");
        assert!(carry_transcript(&home, cwd, "id1", &b).unwrap());
        assert_eq!(std::fs::read_to_string(&tb).unwrap(), "one");
        assert_eq!(std::fs::read_to_string(tb.with_extension("").join("subagents/s.jsonl")).unwrap(), "side");
        assert!(ta.is_file(), "the original stays");
        // an older copy elsewhere never replaces a newer one
        std::fs::write(&tb, "two").unwrap();
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
        std::fs::File::options().write(true).open(&tb).unwrap().set_modified(later).unwrap();
        assert!(!carry_transcript(&home, cwd, "id1", &b).unwrap());
        assert!(carry_transcript(&home, cwd, "id1", &a).unwrap());
        assert_eq!(std::fs::read_to_string(&ta).unwrap(), "two");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn transcript_path() {
        let p = transcript(Path::new("cfg"), Path::new(r"D:\dev\worktree-dev\worktrees\luop\feat\a"), "id1");
        assert_eq!(p, Path::new("cfg").join("projects").join("D--dev-worktree-dev-worktrees-luop-feat-a").join("id1.jsonl"));
        assert!(transcript(Path::new("cfg"), Path::new("/home/u/wd/worktrees/app/feat/a.b"), "x").ends_with("projects/-home-u-wd-worktrees-app-feat-a-b/x.jsonl"));
    }
}
