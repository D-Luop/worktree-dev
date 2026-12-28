//! Agent messages awaiting the user's approval, from the shell:
//!
//!   wtd messages [ls] [--json]                 what's pending approval or queued for delivery
//!   wtd messages approve <id…> | --all         deliver them (each when its target's turn ends)
//!   wtd messages deny <id…> | --all            drop them
//!
//! Deciding is the user's: an agent's shell can't approve its own requests. A delegator and the
//! worktrees nested under it message each other without approval; those are listed as "auto (family)".

use std::io::IsTerminal;
use std::path::Path;

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use wtd_core::model::{Message, MessageState};
use wtd_core::protocol::method;

use crate::{client::Client, settings};

const USAGE: &str = "usage: wtd messages [ls] [--json] | approve <id…>|--all | deny <id…>|--all";

/// `messages.autoApprove` (an opt-in for what is now always on, within a family) means nothing any
/// more: drop it from `config.json`, quietly.
pub fn forget_auto_approve(dev: &Path) {
    let cfg = settings::load_config(dev);
    if cfg.pointer("/messages/autoApprove").is_none() {
        return;
    }
    let _ = settings::update_config(dev, |cfg| {
        if let Some(m) = cfg["messages"].as_object_mut() {
            m.remove("autoApprove");
            if m.is_empty() {
                cfg.as_object_mut().map(|c| c.remove("messages"));
            }
        }
    });
}

#[derive(Debug, PartialEq)]
enum Cmd {
    List { json: bool },
    Decide { approve: bool, ids: Option<Vec<u64>> },
}

fn parse(args: &[String]) -> Result<Cmd> {
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    Ok(match a.as_slice() {
        [] | ["ls"] => Cmd::List { json: false },
        ["--json"] | ["ls", "--json"] => Cmd::List { json: true },
        [v @ ("approve" | "deny"), "--all"] => Cmd::Decide { approve: *v == "approve", ids: None },
        [v @ ("approve" | "deny"), ids @ ..] if !ids.is_empty() => {
            let ids = ids.iter().map(|i| i.trim_start_matches('#').parse::<u64>().with_context(|| format!("'{i}' isn't a message id"))).collect::<Result<_>>()?;
            Cmd::Decide { approve: *v == "approve", ids: Some(ids) }
        }
        _ => bail!("{USAGE}"),
    })
}

fn open(all: Vec<Message>) -> Vec<Message> {
    all.into_iter().filter(|m| matches!(m.state, MessageState::Pending | MessageState::Queued)).collect()
}

/// What `--all` decides: every message still pending.
fn pending_ids(msgs: &[Message]) -> Vec<u64> {
    msgs.iter().filter(|m| m.state == MessageState::Pending).map(|m| m.id).collect()
}

fn row(m: &Message, now: i64) -> String {
    let state = match m.state {
        MessageState::Pending => "pending".to_string(),
        _ if m.auto => "queued, auto (family)".to_string(),
        _ => "queued".to_string(),
    };
    let first: String = m.body.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("").chars().take(80).collect();
    format!("#{:<4} {} → {}  [{state}, {}]\n      {first}", m.id, m.from, m.to, crate::fleet::age(Some(now - m.created)))
}

pub fn main(args: &[String]) -> Result<i32> {
    match parse(args)? {
        Cmd::List { json } => {
            let mut c = Client::connect_required()?;
            let msgs = open(serde_json::from_value(c.request(method::MESSAGE_LIST, json!({}))?)?);
            if json {
                println!("{}", serde_json::to_string_pretty(&msgs)?);
                return Ok(0);
            }
            if msgs.is_empty() {
                println!("no messages awaiting approval or delivery");
            }
            let now = crate::daemon::now();
            for m in msgs.iter().rev() {
                println!("{}", row(m, now));
            }
            Ok(0)
        }
        Cmd::Decide { approve, ids } => {
            if crate::fleet::caller().is_some() || !std::io::stdin().is_terminal() {
                bail!("approving and denying is the user's call: run this in a terminal of your own (an agent's shell can't)");
            }
            let mut c = Client::connect_required()?;
            let ids = match ids {
                Some(ids) => ids,
                None => pending_ids(&serde_json::from_value::<Vec<Message>>(c.request(method::MESSAGE_LIST, json!({}))?)?),
            };
            if ids.is_empty() {
                println!("no messages awaiting approval");
                return Ok(0);
            }
            let r = c.request(method::MESSAGE_DECIDE, json!({ "ids": ids, "approve": approve }))?;
            let done: Vec<u64> = r["decided"].as_array().map(|a| a.iter().filter_map(Value::as_u64).collect()).unwrap_or_default();
            let verb = if approve { "approved" } else { "denied" };
            let list = |v: &[u64]| v.iter().map(|i| format!("#{i}")).collect::<Vec<_>>().join(" ");
            println!("{verb} {}", if done.is_empty() { "nothing".into() } else { list(&done) });
            let skipped: Vec<u64> = ids.iter().copied().filter(|i| !done.contains(i)).collect();
            if !skipped.is_empty() {
                println!("skipped {} (not pending: already decided, or no such message)", list(&skipped));
            }
            if approve && !done.is_empty() {
                println!("each goes in when its target's current turn ends (right away if it's idle; once its session runs if it isn't open)");
            }
            Ok(0)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(s: &str) -> Vec<String> {
        s.split_whitespace().map(String::from).collect()
    }

    fn msg(id: u64, state: MessageState) -> Message {
        Message { id, from: "delegate/r".into(), to: "r/feat/a".into(), body: "\n  do the thing\nmore".into(), state, created: 100, ..Default::default() }
    }

    #[test]
    fn parses_list_and_decide() {
        assert_eq!(parse(&args("")).unwrap(), Cmd::List { json: false });
        assert_eq!(parse(&args("ls --json")).unwrap(), Cmd::List { json: true });
        assert_eq!(parse(&args("approve --all")).unwrap(), Cmd::Decide { approve: true, ids: None });
        assert_eq!(parse(&args("deny 3 #7")).unwrap(), Cmd::Decide { approve: false, ids: Some(vec![3, 7]) });
        assert!(parse(&args("approve")).is_err());
        assert!(parse(&args("approve x")).is_err());
        assert!(parse(&args("approve --all 3")).is_err());
        assert!(parse(&args("auto-approve delegator-to-own-workers")).is_err());
    }

    #[test]
    fn all_means_every_pending_message() {
        let msgs = open(vec![msg(1, MessageState::Pending), msg(2, MessageState::Queued), msg(3, MessageState::Delivered), msg(4, MessageState::Pending), msg(5, MessageState::Denied)]);
        assert_eq!(msgs.iter().map(|m| m.id).collect::<Vec<_>>(), [1, 2, 4]);
        assert_eq!(pending_ids(&msgs), [1, 4]);
        let auto = Message { auto: true, ..msg(9, MessageState::Queued) };
        assert_eq!(row(&auto, 160), "#9    delegate/r → r/feat/a  [queued, auto (family), 1m]\n      do the thing");
    }

    #[test]
    fn the_old_auto_approve_setting_is_dropped_quietly() {
        let t = std::env::temp_dir().join(format!("wtd-msgcfg-{}", std::process::id()));
        std::fs::create_dir_all(t.join(".wtd")).unwrap();
        forget_auto_approve(&t); // no config at all
        settings::save_config(&t, &json!({ "reposDir": "/r", "messages": { "autoApprove": "delegator-to-own-workers" } })).unwrap();
        forget_auto_approve(&t);
        assert_eq!(settings::load_config(&t), json!({ "reposDir": "/r" }));
        settings::save_config(&t, &json!({ "messages": { "autoApprove": "off", "other": 1 } })).unwrap();
        forget_auto_approve(&t);
        assert_eq!(settings::load_config(&t), json!({ "messages": { "other": 1 } }));
        std::fs::remove_dir_all(&t).ok();
    }
}
