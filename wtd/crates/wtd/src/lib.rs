//! WorkTreeDev v2 for Windows: daemon, hook client, session wrapper, tray, MCP server, CLI.
//! Two binaries share this library: `wtd.exe` (console CLI) and `wtd-tray.exe` (windowless tray).

pub mod agent;
pub mod attach;
pub mod automation;
pub mod boards;
pub mod changes;
pub mod client;
pub mod codex;
pub mod custom;
pub mod console;
#[cfg(windows)]
pub mod flyout;
pub mod flyout_new;
pub mod flyout_update;
pub mod fleet;
pub mod daemon;
pub mod daylog;
pub mod docs;
pub mod frontend;
pub mod gitx;
pub mod guard;
pub mod handoff;
pub mod hook;
pub mod identity;
pub mod ipc;
pub mod isolated;
pub mod issues;
pub mod limit;
pub mod linked;
pub mod mcp;
pub mod messages;
pub mod new;
pub mod nudge;
pub mod paths;
pub mod peer;
pub mod platforms;
pub mod pr;
pub mod program;
pub mod proposal;
pub mod repo_review;
pub mod repos;
pub mod reset;
pub mod review;
pub mod run;
pub mod session_env;
pub mod settings;
pub mod setup;
pub mod statusfile;
pub mod term;
pub mod ticket;
pub mod tokens;
mod tools;
pub mod top;
#[cfg_attr(unix, path = "tray_unix.rs")]
pub mod tray;
pub mod tui;
pub mod updater;
pub mod sys;
pub mod wsl_backend;
pub mod wt;

use anyhow::Result;
use serde_json::json;
use wtd_core::model::Worktree;
use wtd_core::protocol::method;

const USAGE: &str = "\
wtd — WorkTreeDev fleet tool

Worktrees & sessions (also on PATH as plain `agent`, `archive`, … via ~/.local/bin shims)
  wtd agent <slug> <name> [--from ref] [--account a] [--issue-file md] [--no-claude] [--platform p] [ref…]
                                     create-or-open a worktree and its agent session
  wtd agent stop|rm|done|pr|wip …    manage worktrees (`wtd agent` for details)
  wtd agent list [--repo r] [--status s] [--json] | show <slug> <name>
                                     every worktree and what it's doing · one in detail
  wtd agent tail <slug> <name> [n]   the last n messages of that session's conversation
  wtd agent send <slug> <name> <text…>|--file p
                                     type instructions into it (sent by an agent, you approve it first)
  wtd messages [ls] [--json] | approve <id…>|--all | deny <id…>|--all
                                     agent messages awaiting your approval: list, approve, deny
  wtd messages auto-approve [off|delegator-to-own-workers]
                                     what is approved without asking (off by default)
  wtd agent fresh [<slug> <name>]    a new conversation in the same worktree, starting from its plan
  wtd new [<slug>] [--in terminal|zed]
                                     New Session wizard in the console (repo → branch)
  wtd archive <slug> <name>          park a worktree under worktrees/<slug>/archive (branch kept)
  wtd assistant                      the dev-root assistant session
  wtd close                          end the session this terminal belongs to
  wtd review <slug> <name> [--deep] [--model m] …
                                     review a worktree's branch (reports open in VS Code;
                                     WTD_REVIEW_NO_OPEN=1 leaves them on disk)
  wtd review --repo [<slug>[@branch] | <slug> <name>]
                                     audit a whole repo: duplication, security, bugs
  wtd ask <slug>[@branch] [question] ask an expert about another repo/branch
  wtd ref add|sync|rm|ls …           read-only reference checkouts for agents
  wtd preview <file.html> [label]    stage an HTML mockup as a Changes-panel tab
  wtd term [n|all]                   what you last ran in this worktree's shell, for its agent to read
  wtd reset-worktree [--yes]         empty this scratch worktree (lists first; refuses elsewhere)
  wtd push                           push this branch: to origin if you may, else to your fork (made once)
  wtd draft-pr [--dry-run]           open or update a draft PR from pr-notes.md
  wtd docs new|ls|open|url|serve …   documents, proposals and trackers on a local site (<dev>/docs)
  wtd daylog [today|yesterday|<date>|week] [--owner o] [--json]
                                     what got done, per day, repo and task (also a page of the docs site)
  wtd daylog add <text>              add a line of your own
  wtd preflight [<slug>/<name>]      run the repo's PR guardrails here (agent pr requires a pass)
  wtd identity ls|set|rm|check|detect|strict …
                                     git identities (personal, work) that must not mix
  wtd ticket link|unlink|sync|show … the linked GitHub issue/PR, written to github-issue-spec.md
  wtd ticket link-branch             create this branch on GitHub linked to its issue (before the first push)
  wtd custom ls|effective|new|disable|apply|proposals …
                                     presets: skills/agents/commands/rules/tools/CLAUDE.md/AGENTS.md/hooks
                                     per platform and repo (.wtd/custom)
  wtd tokens [--all] [--json]        tokens and estimated cost per worktree (--all: removed ones too)
  wtd ship                           package the toolkit for another machine
  wtd update [--check] [--channel stable|beta] [--apply-now [--yes]]
                                     check for / download / apply a new release (installed builds)
  wtd update status|config …         update state as JSON; auto / channel / restart-with-live-sessions
  wtd version                        version, channel, program dir, dev root, commit (JSON)
  wtd setup [--repair] [--uninstall [--keep-data]] [--dev-root d] [--from payload] [--yes] [--skip steps]
                                     install / repair / remove WorkTreeDev for this user (idempotent)
  wtd setup --migrate                move a checkout install's program files to the program dir

Fleet & daemon
  wtd daemon start|stop [--force]|restart|status|run
                                     control the background daemon (--force: also end hosted sessions), and with
                                     it the installs connected in WSL (--here: only this one)
  wtd ls [--json]                    list worktrees (status, git, live session)
  wtd top [--json] [--watch] [--refresh-disk]
                                     CPU / memory / disk I/O per session (+ top processes), disk per worktree
  wtd platforms [--refresh]          where worktrees can run: windows + WSL distros and their tools (JSON)
  wtd config platform [--repo <slug>] [windows|wsl:<distro>|--clear]
                                     the default platform for new worktrees (global, or one repo's)
  wtd automation [ls] | set <name> on|off [--account <name>]
                                     what wtd does by itself: done on merge, resume after a limit, …
  wtd open <slug/name> [--in vscode|zed|terminal]
                                     show a worktree's session (default: `wtd frontend`)
  wtd frontend [vscode|zed|terminal] show or set the default frontend
  wtd tui                            the fleet in this terminal: roster, live session, changes/diffs
  wtd changes <slug/name> [working|<sha>]
                                     branch commits / a diff as JSON (files → hunks → lines)
  wtd stop <slug/name>               end a worktree's live session (kills its process tree)
  wtd refresh [slug/name]            rescan worktrees and re-check git now
  wtd worktree parent <slug/name> <delegate/slug|none>
                                     nest a worktree under its delegator in the roster
  wtd hook <event>                   Claude Code hook handler (reads hook JSON on stdin)
  wtd hook plan-nudge                PreToolUse reminder to write / update the active plan
  wtd mcp                            stdio MCP server: read-only fleet tools for agents
  wtd tray [--spawn|--quit|--logon on|off]
                                     notification-area icon: sessions, new session, start/stop the daemon
  wtd repo ls|add|rm|fetch|set-github … repos (JSON output; see `wtd repo`)
  wtd account ls|add|rm|use …        Claude / Codex logins and role defaults (JSON output)
  wtd env                            installed CLIs, GitHub login + scopes, tray-at-logon
  wtd run [--kind k] [--account a] -- <program> [args…]
                                     run a session inside a tracked job, in this terminal
  wtd host [--kind k] [--account a] -- <program> [args…]
                                     open-or-attach the worktree's daemon-hosted session
                                     (survives VSCode reloads; falls back to `run` without the daemon)
  wtd attach [<worktree>]            attach this terminal to a running hosted session

The other side of WSL (docs/design/peers.md)
  wtd peer on <distro> | off <name>  from Windows: run sessions in a WSL distro too (installs WorkTreeDev there if needed)
  wtd peer ls|detect|add|rm|test|retry …
                                     show and drive another WorkTreeDev's worktrees here, as <slug>@<peer>/<name>
  wtd bridge [--start]               this side's daemon on stdin/stdout: what a peer runs to reach it";

pub fn cli_main() -> ! {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match args.first().map(String::as_str) {
        // the hook must never fail, and prints only hook JSON: it runs inside every agent's tool calls
        Some("hook") => hook::main(&args[1..]),
        Some(cmd) => match dispatch(cmd, &args[1..]) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("wtd {cmd}: {e:#}");
                1
            }
        },
        None => {
            println!("{USAGE}");
            2
        }
    };
    std::process::exit(code);
}

fn dispatch(cmd: &str, rest: &[String]) -> Result<i32> {
    if let Some(r) = peer::remote::intercept(cmd, rest) {
        return r;
    }
    match cmd {
        "daemon" => daemon::main(rest),
        "run" => run::main(rest),
        "host" => attach::host_main(rest),
        "attach" => attach::attach_main(rest),
        "bridge" => peer::bridge::main(rest),
        "peer" => peer::cli::main(rest),
        "mcp" => mcp::main(),
        "tray" => tray::main(rest),
        "open" => frontend::open_main(rest),
        "new" => new::main(rest),
        "changes" => changes::main(rest),
        "tui" => tui::main(rest),
        "frontend" => frontend::frontend_main(rest),
        "repo" => settings::repo_main(rest),
        "account" => settings::account_main(rest),
        "env" => settings::env_main(rest),
        "platforms" => platforms::main(rest),
        "config" => platforms::config_main(rest),
        "board" => boards::main(rest),
        "migrate" => linked::main(rest),
        "ls" => ls_cmd(rest.iter().any(|a| a == "--json")),
        "top" => top::main(rest),
        "agent" => agent::main(rest),
        "messages" => messages::main(rest),
        "archive" => agent::archive_main(rest),
        "close" => agent::close_main(),
        "assistant" => agent::assistant_main(rest),
        "ref" => gitx::ref_main(rest),
        "preflight" => guard::preflight_main(rest),
        "guard" => guard::guard_main(rest),
        "identity" => identity::main(rest),
        "ticket" => ticket::main(rest),
        "custom" => custom::main(rest),
        "review" => review::main(rest),
        "wt-review" => review::wt_review_main(rest),
        "ask" => tools::ask_main(rest),
        "preview" => tools::preview_main(rest),
        "term" => term::main(rest),
        "reset-worktree" => reset::main(rest),
        "draft-pr" => pr::draft_main(rest),
        "push" => pr::push_main(rest),
        "docs" => docs::main(rest),
        "daylog" => daylog::main(rest),
        "automation" => automation::main(rest),
        "tokens" => tokens::main(rest),
        "ship" => tools::ship_main(rest),
        "update" => updater::cli::main(rest),
        "version" | "--version" | "-V" => program::version_main(rest),
        "setup" if rest.iter().any(|a| a == "--migrate") => program::setup_main(rest),
        "setup" => setup::main(rest),
        "stop" => {
            let id = rest.first().ok_or_else(|| anyhow::anyhow!("usage: wtd stop <slug/name>"))?;
            let r = client::Client::connect_required()?.request(method::SESSION_STOP, json!({ "id": id }))?;
            println!("stopped {} session(s) of {id}", r["stopped"]);
            Ok(0)
        }
        "refresh" => {
            let mut c = client::Client::connect_required()?;
            c.request(method::REFRESH, json!({ "id": rest.first() }))?;
            Ok(0)
        }
        "group" => group(rest),
        "worktree" => match rest {
            [sub, wt, p] if sub == "parent" => {
                let parent = if p == "none" { None } else { Some(p.as_str()) };
                client::Client::connect_required()?.request(method::WORKTREE_PARENT, json!({ "worktree": wt, "parent": parent }))?;
                println!("{}", match parent { Some(p) => format!("nested {wt} under {p}"), None => format!("{wt} is no longer nested") });
                Ok(0)
            }
            _ => anyhow::bail!("usage: wtd worktree parent <slug/name> <delegate/slug|none>"),
        },
        "issues" => issues::main(rest),
        "help" | "--help" | "-h" => {
            println!("{USAGE}");
            Ok(0)
        }
        _ => {
            eprintln!("{USAGE}");
            Ok(2)
        }
    }
}

pub(crate) fn ls_cmd(as_json: bool) -> Result<i32> {
    let v = client::Client::connect_required()?.request(method::FLEET_LIST, json!({}))?;
    if as_json {
        println!("{}", serde_json::to_string_pretty(&v)?);
        return Ok(0);
    }
    let wts: Vec<Worktree> = serde_json::from_value(v)?;
    println!("{:<34} {:<10} {:<5} {:<6} {}", "WORKTREE", "STATUS", "LIVE", "GIT", "PLAN");
    for w in wts {
        let git = if !w.git.known { "?".to_string() } else {
            format!("{}{}", if w.git.ahead > 0 { format!("↑{}", w.git.ahead) } else { String::new() }, if w.git.dirty { "●" } else { "" })
        };
        println!("{:<34} {:<10} {:<5} {:<6} {}", w.id, if w.unreachable { "offline" } else { w.status.as_str() }, if w.live { "yes" } else { "" }, git, w.plan_title.unwrap_or_default());
    }
    Ok(0)
}

/// `wtd group ls | add <name> | rename <id> <name> | rm <id> | assign <worktree> <id|none> | order <id>…`
fn group(rest: &[String]) -> Result<i32> {
    let mut c = client::Client::connect_required()?;
    let a: Vec<&str> = rest.iter().map(String::as_str).collect();
    let r = match a.as_slice() {
        [] | ["ls"] => {
            let snap = c.request(method::FLEET_LIST, json!({}))?;
            let wts: Vec<Worktree> = serde_json::from_value(snap)?;
            // groups come with the subscription snapshot; ask for one and read it
            c.request(method::SUBSCRIBE, json!({}))?;
            if let Some(wtd_core::protocol::ServerLine::Push(wtd_core::protocol::Push::Snapshot { snapshot, .. })) = c.read()? {
                for g in &snapshot.groups {
                    let n = wts.iter().filter(|w| w.group.as_deref() == Some(g.id.as_str())).count();
                    println!("{:<6} {:<30} {n} worktree(s){}", g.id, g.name, if g.collapsed { " (collapsed)" } else { "" });
                }
                println!("{:<6} {:<30} {} worktree(s)", "-", "Ungrouped", wts.iter().filter(|w| w.group.is_none() && w.id != "_dev").count());
            }
            return Ok(0);
        }
        ["add", name] => c.request(method::GROUP_CREATE, json!({ "name": name }))?,
        ["rename", id, name] => c.request(method::GROUP_UPDATE, json!({ "id": id, "name": name }))?,
        ["rm", id] => c.request(method::GROUP_DELETE, json!({ "id": id }))?,
        ["assign", wt, g] => c.request(method::GROUP_ASSIGN, json!({ "worktree": wt, "group": if *g == "none" { None } else { Some(*g) } }))?,
        ["order", ids @ ..] => c.request(method::GROUP_REORDER, json!({ "ids": ids }))?,
        _ => anyhow::bail!("usage: wtd group ls | add <name> | rename <id> <name> | rm <id> | assign <worktree> <id|none> | order <id>…"),
    };
    println!("{r}");
    Ok(0)
}
