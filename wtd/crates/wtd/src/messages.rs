//! Agent messages awaiting the user's approval, from the shell:
//!
//!   wtd messages [ls] [--json]                 what's pending approval or queued for delivery
//!   wtd messages approve <id…> | --all         deliver them (each when its target's turn ends)
//!   wtd messages deny <id…> | --all            drop them
//!   wtd messages auto-approve [off|delegator-to-own-workers]
//!                                              show or set what the daemon approves by itself
//!
//! Deciding is the user's: an agent's shell can't approve its own requests.

use std::io::IsTerminal;
use std::path::Path;

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use wtd_core::model::{Message, MessageState, Worktree};
use wtd_core::protocol::method;

use crate::{client::Client, paths, settings};

const USAGE: &str = "usage: wtd messages [ls] [--json] | approve <id…>|--all | deny <id…>|--all | auto-approve [off|delegator-to-own-workers]";

/// `config.json` → `messages.autoApprove`: what the daemon approves without asking.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AutoApprove {
    #[default]
    Off,
    /// A delegator's messages to the worktrees nested under it (their `parent` is the delegator).
    DelegatorToOwnWorkers,
}

impl AutoApprove {
    const KEY: &'static str = "/messages/autoApprove";

    pub fn name(self) -> &'static str {
        match self {
            AutoApprove::Off => "off",
            AutoApprove::DelegatorToOwnWorkers => "delegator-to-own-workers",
        }
    }

    fn parse(s: &str) -> Option<AutoApprove> {
        [AutoApprove::Off, AutoApprove::DelegatorToOwnWorkers].into_iter().find(|m| m.name() == s)
    }

    pub fn load(dev: &Path) -> AutoApprove {
        settings::load_config(dev).pointer(Self::KEY).and_then(Value::as_str).and_then(Self::parse).unwrap_or_default()
    }

    pub fn save(self, dev: &Path) -> Result<()> {
        settings::update_config(dev, |cfg| {
            if !cfg["messages"].is_object() {
                cfg["messages"] = json!({});
            }
            cfg["messages"]["autoApprove"] = json!(self.name());
        })
    }

    /// Does this mode approve `from`'s message to `to` without asking? Never across delegators, to a
    /// peer's worktree or to one that isn't nested under the sender.
    pub fn approves(self, from: &str, to: &Worktree) -> bool {
        self == AutoApprove::DelegatorToOwnWorkers && paths::is_delegate_id(from) && to.peer.is_none() && to.parent.as_deref() == Some(from)
    }
}

#[derive(Debug, PartialEq)]
enum Cmd {
    List { json: bool },
    Decide { approve: bool, ids: Option<Vec<u64>> },
    AutoApprove(Option<AutoApprove>),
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
        ["auto-approve"] => Cmd::AutoApprove(None),
        ["auto-approve", m] => Cmd::AutoApprove(Some(AutoApprove::parse(m).with_context(|| format!("no mode '{m}' (off, delegator-to-own-workers)"))?)),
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
        _ if m.auto => "queued (auto-approved)".to_string(),
        _ => "queued".to_string(),
    };
    let first: String = m.body.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("").chars().take(80).collect();
    format!("#{:<4} {} → {}  [{state}, {}]\n      {first}", m.id, m.from, m.to, crate::fleet::age(Some(now - m.created)))
}

pub fn main(args: &[String]) -> Result<i32> {
    let dev = paths::dev_root()?;
    match parse(args)? {
        Cmd::AutoApprove(None) => settings::out(json!({ "autoApprove": AutoApprove::load(&dev).name() })),
        Cmd::AutoApprove(Some(m)) => {
            if crate::fleet::caller().is_some() {
                bail!("only the user changes what is approved automatically (run this in a terminal of your own, or use the Settings page)");
            }
            m.save(&dev)?;
            settings::out(json!({ "autoApprove": m.name() }))
        }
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
        assert_eq!(parse(&args("auto-approve delegator-to-own-workers")).unwrap(), Cmd::AutoApprove(Some(AutoApprove::DelegatorToOwnWorkers)));
        assert!(parse(&args("auto-approve always")).is_err());
    }

    #[test]
    fn all_means_every_pending_message() {
        let msgs = open(vec![msg(1, MessageState::Pending), msg(2, MessageState::Queued), msg(3, MessageState::Delivered), msg(4, MessageState::Pending), msg(5, MessageState::Denied)]);
        assert_eq!(msgs.iter().map(|m| m.id).collect::<Vec<_>>(), [1, 2, 4]);
        assert_eq!(pending_ids(&msgs), [1, 4]);
        let auto = Message { auto: true, ..msg(9, MessageState::Queued) };
        assert_eq!(row(&auto, 160), "#9    delegate/r → r/feat/a  [queued (auto-approved), 1m]\n      do the thing");
    }

    #[test]
    fn auto_approve_only_reaches_the_senders_own_workers() {
        let wt = |parent: Option<&str>, peer: Option<&str>| Worktree { id: "r/feat/a".into(), parent: parent.map(String::from), peer: peer.map(String::from), ..Default::default() };
        let on = AutoApprove::DelegatorToOwnWorkers;
        assert!(on.approves("delegate/r", &wt(Some("delegate/r"), None)));
        assert!(!AutoApprove::Off.approves("delegate/r", &wt(Some("delegate/r"), None)));
        assert!(!on.approves("delegate/other", &wt(Some("delegate/r"), None)), "another delegator's worker");
        assert!(!on.approves("delegate/r", &wt(None, None)), "not nested");
        assert!(!on.approves("r/feat/b", &wt(Some("r/feat/b"), None)), "not a delegator");
        assert!(!on.approves("delegate/r", &wt(Some("delegate/r"), Some("wsl"))), "a peer's worktree");
        let delegator = Worktree { id: "delegate/other".into(), ..Default::default() };
        assert!(!on.approves("delegate/r", &delegator), "delegator to delegator");
    }

    #[test]
    fn auto_approve_setting_round_trips_and_defaults_off() {
        let t = std::env::temp_dir().join(format!("wtd-msgcfg-{}", std::process::id()));
        std::fs::create_dir_all(t.join(".wtd")).unwrap();
        assert_eq!(AutoApprove::load(&t), AutoApprove::Off);
        settings::save_config(&t, &json!({ "reposDir": "/r", "messages": "junk" })).unwrap();
        assert_eq!(AutoApprove::load(&t), AutoApprove::Off);
        AutoApprove::DelegatorToOwnWorkers.save(&t).unwrap();
        assert_eq!(AutoApprove::load(&t), AutoApprove::DelegatorToOwnWorkers);
        assert_eq!(settings::load_config(&t)["reposDir"], "/r");
        std::fs::remove_dir_all(&t).ok();
    }
}
