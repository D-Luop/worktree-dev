//! `wtd hook <event>`: Claude Code hook handler (and `agent done|pr|wip`, the reviewer's
//! `reviewing|reviewed`). Runs on every tool call of every agent, so it does the minimum: read the
//! hook JSON, apply the status machine to the worktree's files, ping the daemon, exit 0.

use std::io::{IsTerminal, Read};
use std::path::PathBuf;

use serde::Deserialize;
use wtd_core::protocol::{method, HookParams};
use wtd_core::status::{apply, Event, StatusState};

use crate::{client::Client, paths, statusfile};

/// Notifications that are a question to the user.
const ASKING: [&str; 2] = ["permission_prompt", "elicitation_dialog"];

#[derive(Deserialize, Default)]
struct HookInput {
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    tool_input: Option<serde_json::Value>,
    #[serde(default)]
    tool_response: Option<ToolResponse>,
    /// StopFailure: the API error text, e.g. "You've hit your session limit · resets 10:20pm".
    #[serde(default)]
    last_assistant_message: Option<String>,
    #[serde(default)]
    error_details: Option<String>,
    #[serde(default)]
    notification_type: Option<String>,
    /// SessionStart: `startup` | `resume` | `clear` | `compact`.
    #[serde(default)]
    source: Option<String>,
    /// Codex's PostModelRequest: `completed` | `failed` | `cancelled`, and why it failed.
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    error: Option<serde_json::Value>,
    /// SessionEnd: `clear` | `logout` | `prompt_input_exit` | …
    #[serde(default)]
    reason: Option<String>,
}
#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct ToolResponse {
    #[serde(default)]
    file_path: Option<String>,
}

/// Never fails the caller: a hook error must not disturb the agent.
pub fn main(args: &[String]) -> i32 {
    if let Err(e) = run(args) {
        if std::env::var_os("WTD_DEBUG").is_some() {
            eprintln!("wtd hook: {e:#}");
        }
    }
    0
}

fn run(args: &[String]) -> anyhow::Result<()> {
    let mut word = args.first().map(String::as_str).unwrap_or("");
    let mut input = HookInput::default();
    if !std::io::stdin().is_terminal() {
        let mut buf = String::new();
        std::io::stdin().read_to_string(&mut buf)?;
        if !buf.trim().is_empty() {
            input = serde_json::from_str(&buf).unwrap_or_default();
        }
    }
    if word == "model-request" {
        let Some(e) = codex_limit(&input) else { return Ok(()) };
        (word, input.last_assistant_message) = ("limited", Some(e));
    }
    if word == "session-start" {
        let path_step = crate::isolated::session_start(&paths::dev_root()?);
        // a compaction can run mid-turn
        if !matches!(input.source.as_deref(), Some("startup" | "resume" | "clear")) {
            return path_step;
        }
    }
    // Claude: tool_input.file_path. Codex edits through apply_patch: the path is inside the patch.
    let mut path = input
        .tool_input
        .as_ref()
        .and_then(|t| t.get("file_path").and_then(|p| p.as_str()).map(String::from))
        .or_else(|| input.tool_response.and_then(|t| t.file_path))
        .or_else(|| input.tool_input.as_ref().and_then(crate::codex::patched_path))
        .unwrap_or_default();
    // relative paths (Codex patches) → absolute, so the scratch-file checks see `/pr-notes.md` etc.
    if !path.is_empty() && !std::path::Path::new(&path).is_absolute() && !path.starts_with('/') {
        if let Some(c) = input.cwd.as_deref() {
            path = format!("{}/{}", c.trim_end_matches(['/', '\\']), path);
        }
    }
    let mut ev = match word {
        "session-start" => Some(Event::Idle),
        "sessionend" if input.reason.as_deref() == Some("clear") => Some(Event::Clear),
        _ => Event::from_word(word, &path),
    };
    if ev.is_none() && word != "plan-nudge" {
        anyhow::bail!("unknown event '{word}'");
    }
    if let Some(Event::Limited { resets_at }) = &mut ev {
        let (now, off) = (crate::daemon::now(), crate::daemon::local_offset());
        *resets_at = [&input.last_assistant_message, &input.error_details]
            .into_iter()
            .flatten()
            .find_map(|t| crate::limit::parse_reset(t, now, off))
            .unwrap_or(0);
    }
    // the turn has paused on a question, which looks like any other pause otherwise
    let asking = word == "stop" && input.notification_type.as_deref().is_some_and(|t| ASKING.contains(&t));
    let session = input.session_id.take().unwrap_or_default();

    let dir: PathBuf = std::env::var("CLAUDE_PROJECT_DIR")
        .ok()
        .filter(|s| !s.is_empty())
        .or(input.cwd)
        .map(|s| crate::wsl_backend::path::host_path(&s, crate::wsl_backend::caller_distro().as_deref()))
        .unwrap_or(std::env::current_dir()?);
    let dev = paths::dev_root()?;
    let Some(wt) = paths::resolve_worktree(&dev, &dir) else { return Ok(()) }; // not ours
    crate::linked::note_session(&dev, &wt.id, &wt.root, &session);
    let Some(ev) = ev else { return crate::nudge::hook(&dev, &wt, &session, &path) };

    let old = statusfile::read(&wt.root);
    let ev = if nothing_ended(word, input.notification_type.as_deref(), old) { Event::Sync } else { ev };
    let new = apply(old, &ev);
    let changed = new != old;
    if changed {
        statusfile::write(&dev, &wt.id, &wt.root, old, new)?;
    }
    // Ping the daemon so the UI updates instantly. Unchanged tool calls still count as activity (they
    // schedule a git refresh), but skip the connect for them unless the daemon is up — connect() on a
    // missing pipe fails in microseconds, so this stays cheap either way.
    if let Ok(Some(mut c)) = Client::connect() {
        let _ = c.notify(method::HOOK, HookParams {
            dir: wt.root.to_string_lossy().into(),
            event: if asking { "ask" } else { word }.into(),
            status: new.status,
            changed,
            resets_at: new.resets_at,
        });
    }
    // Turn ended: ring the terminal bell so VSCode badges the session's tab while it's unfocused.
    if matches!(ev, Event::Stop | Event::Limited { .. }) {
        crate::sys::ring_terminal_bell();
    }
    Ok(())
}

/// The message of a Codex request refused for a usage limit. Other failures are retried, or shown by Codex.
fn codex_limit(i: &HookInput) -> Option<String> {
    let e = i.error.as_ref().filter(|_| i.status.as_deref() == Some("failed"))?;
    let text = e.as_str().or_else(|| e.get("message")?.as_str())?;
    text.to_ascii_lowercase().contains("usage limit").then(|| text.to_string())
}

/// Claude's "waiting for your input" notification on a session that hasn't been prompted yet (new, or
/// just `/clear`ed): no turn ended, so it stays unstarted. A permission question still counts.
fn nothing_ended(word: &str, notification: Option<&str>, old: StatusState) -> bool {
    word == "stop" && old == StatusState::default() && notification.is_some_and(|t| !ASKING.contains(&t))
}

#[cfg(test)]
mod tests {
    use super::*;
    use wtd_core::status::Status;

    #[test]
    fn idle_notification_leaves_an_unstarted_session_alone() {
        let new = StatusState::default();
        assert!(nothing_ended("stop", Some("idle_prompt"), new));
        assert!(!nothing_ended("stop", Some("permission_prompt"), new));
        assert!(!nothing_ended("stop", None, new), "a Stop hook: a turn did end");
        assert!(!nothing_ended("stop", Some("idle_prompt"), StatusState { status: Status::Working, ..new }));
    }

    #[test]
    fn knows_a_codex_usage_limit_from_other_failures() {
        let of = |t: &str| codex_limit(&serde_json::from_str(t).unwrap());
        assert!(of(r#"{"status":"failed","error":"You’ve hit your usage limit. Upgrade to Pro or try again at 3:08 PM."}"#).is_some());
        assert!(of(r#"{"status":"failed","error":"stream disconnected before completion"}"#).is_none());
        assert!(of(r#"{"status":"completed","error":null}"#).is_none());
        assert!(of("{}").is_none());
    }

    #[test]
    fn reads_why_a_session_ended() {
        let i: HookInput = serde_json::from_str(r#"{"hook_event_name":"SessionEnd","reason":"clear"}"#).unwrap();
        assert_eq!(i.reason.as_deref(), Some("clear"));
    }
}
