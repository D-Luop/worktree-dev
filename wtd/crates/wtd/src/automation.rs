//! What wtd does by itself, each with an off switch (`config.json` → `automation`):
//!
//!   wtd automation [ls]                 the switches, as JSON for scripts
//!   wtd automation set <name> on|off
//!   wtd automation set resume-after-limit on|off --account <name>    for one account (`codex:<name>` for Codex)
//!
//! The daemon reads the switches when they are set here, and every minute for edits made by hand.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{bail, Context, Result};
use serde_json::{json, Map, Value};
use wtd_core::protocol::method;

use crate::{client::Client, paths, settings};

struct Switch {
    name: &'static str,
    key: &'static str,
    default: bool,
    what: &'static str,
}

const DONE_ON_MERGE: Switch = Switch { name: "done-on-merge", key: "doneOnMerge", default: true, what: "mark a worktree done when its PR is merged" };
const RESUME: Switch = Switch { name: "resume-after-limit", key: "resumeAfterLimit", default: false, what: "continue sessions after a usage limit resets (uses your quota)" };
const DAILY_LOG: Switch = Switch { name: "daily-log", key: "dailyLog", default: true, what: "keep the daily log (wtd daylog)" };
const SUMMARIES: Switch = Switch { name: "daily-log-summaries", key: "dailyLogSummaries", default: false, what: "have Claude word each finished day's log (uses your quota)" };
/// `automation` key: account → on or off, where it differs from [`RESUME`].
const RESUME_ACCOUNTS: &str = "resumeAfterLimitAccounts";
const ALL: [Switch; 4] = [DONE_ON_MERGE, RESUME, DAILY_LOG, SUMMARIES];

#[derive(Debug, Clone, PartialEq)]
pub struct Switches {
    pub done_on_merge: bool,
    /// For accounts without a setting of their own.
    resume_after_limit: bool,
    resume_accounts: BTreeMap<String, bool>,
    pub daily_log: bool,
    pub summaries: bool,
}

impl Default for Switches {
    fn default() -> Self {
        Switches::from(&Value::Null)
    }
}

impl Switches {
    pub fn load(dev: &Path) -> Switches {
        Switches::from(&settings::load_config(dev))
    }

    fn from(cfg: &Value) -> Switches {
        let on = |s: &Switch| cfg.pointer(&format!("/automation/{}", s.key)).and_then(Value::as_bool).unwrap_or(s.default);
        let resume_accounts = cfg.pointer(&format!("/automation/{RESUME_ACCOUNTS}")).and_then(Value::as_object).into_iter().flatten().filter_map(|(k, v)| Some((k.clone(), v.as_bool()?))).collect();
        Switches { done_on_merge: on(&DONE_ON_MERGE), resume_after_limit: on(&RESUME), resume_accounts, daily_log: on(&DAILY_LOG), summaries: on(&SUMMARIES) }
    }

    /// Continue this account's sessions after its usage limit resets.
    pub fn resumes(&self, account: &str) -> bool {
        // the main switch was offered for Claude sessions: a Codex account is switched on by itself
        self.resume_accounts.get(account).copied().unwrap_or(self.resume_after_limit && !account.starts_with("codex:"))
    }

    fn values(&self) -> [bool; 4] {
        [self.done_on_merge, self.resume_after_limit, self.daily_log, self.summaries]
    }
}

pub fn set(dev: &Path, name: &str, on: bool) -> Result<()> {
    let s = ALL.iter().find(|s| s.name == name || s.key == name).with_context(|| format!("no switch '{name}' ({})", ALL.map(|s| s.name).join(", ")))?;
    settings::update_config(dev, |cfg| {
        if !cfg["automation"].is_object() {
            cfg["automation"] = json!({});
        }
        cfg["automation"][s.key] = json!(on);
        if s.key == RESUME.key {
            cfg["automation"].as_object_mut().unwrap().remove(RESUME_ACCOUNTS); // now the same for every account
        }
    })
}

/// Continue one account's sessions or not, whatever the others do. `None` forgets its setting.
pub fn set_resume(dev: &Path, account: &str, on: Option<bool>) -> Result<()> {
    if on.is_none() && !Switches::load(dev).resume_accounts.contains_key(account) {
        return Ok(());
    }
    settings::update_config(dev, |cfg| {
        if !cfg["automation"].is_object() {
            cfg["automation"] = json!({});
        }
        let a = &mut cfg["automation"][RESUME_ACCOUNTS];
        if !a.is_object() {
            *a = json!({});
        }
        match on {
            Some(on) => a[account] = json!(on),
            None => { a.as_object_mut().unwrap().remove(account); }
        }
    })
}

fn refresh_daemon() {
    if let Ok(Some(mut c)) = Client::connect() {
        let _ = c.request(method::AUTOMATION_REFRESH, json!({})); // an older daemon picks it up on restart
    }
}

pub fn main(args: &[String]) -> Result<i32> {
    use std::io::IsTerminal;
    let dev = paths::dev_root()?;
    let a: Vec<&str> = args.iter().map(String::as_str).filter(|a| *a != "--json").collect();
    match a.as_slice() {
        [] | ["ls"] => {
            let s = Switches::load(&dev);
            let now = s.values();
            if a.len() == args.len() && std::io::stdout().is_terminal() {
                for (s, on) in ALL.iter().zip(now) {
                    println!("{:<4} {:<21} {}", if on { "on" } else { "off" }, s.name, s.what);
                }
                for (account, on) in &s.resume_accounts {
                    println!("{:<4} {:<21} for the account '{account}'", if *on { "on" } else { "off" }, RESUME.name);
                }
                return Ok(0);
            }
            let mut m: Map<String, Value> = ALL.iter().zip(now).map(|(s, on)| (s.key.to_string(), json!(on))).collect();
            m.insert(RESUME_ACCOUNTS.into(), json!(s.resume_accounts));
            settings::out(Value::Object(m))
        }
        ["set", name, v @ ("on" | "off")] => {
            set(&dev, name, *v == "on")?;
            refresh_daemon();
            settings::out(json!({ "ok": true }))
        }
        ["set", name, v @ ("on" | "off"), "--account", account] => {
            if *name != RESUME.name && *name != RESUME.key {
                bail!("only {} is set per account", RESUME.name);
            }
            if !settings::account_list(&paths::home_dir()?).iter().any(|a| (if a.provider == "codex" { format!("codex:{}", a.name) } else { a.name.clone() }) == *account) {
                bail!("no account '{account}'");
            }
            set_resume(&dev, account, Some(*v == "on"))?;
            refresh_daemon();
            settings::out(json!({ "ok": true }))
        }
        _ => bail!("usage: wtd automation [ls] | set <{}> on|off [--account <name>]", ALL.map(|s| s.name).join("|")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_costs_nothing_is_on_by_default() {
        let s = Switches::default();
        assert_eq!(s.values(), [true, false, true, false]);
        assert_eq!(Switches::from(&json!({ "automation": "junk" })), s);
    }

    #[test]
    fn sets_one_switch_and_keeps_the_rest_of_the_config() {
        let t = std::env::temp_dir().join(format!("wtd-automation-{}", std::process::id()));
        std::fs::create_dir_all(t.join(".wtd")).unwrap();
        settings::save_config(&t, &json!({ "reposDir": "/r", "automation": null })).unwrap();
        set(&t, "resume-after-limit", true).unwrap();
        set(&t, "doneOnMerge", false).unwrap();
        assert!(set(&t, "nope", true).is_err());
        assert_eq!(Switches::load(&t).values(), [false, true, true, false]);
        assert_eq!(settings::load_config(&t)["reposDir"], "/r");
        std::fs::remove_dir_all(&t).ok();
    }

    #[test]
    fn an_account_can_differ_until_all_are_set_again() {
        let t = std::env::temp_dir().join(format!("wtd-automation-acct-{}", std::process::id()));
        std::fs::create_dir_all(t.join(".wtd")).unwrap();
        let now = || { let s = Switches::load(&t); (s.resumes("default"), s.resumes("work")) };
        set_resume(&t, "work", Some(true)).unwrap();
        assert_eq!(now(), (false, true));
        set(&t, "done-on-merge", false).unwrap();
        assert_eq!(now(), (false, true), "another switch leaves it alone");
        set(&t, "resume-after-limit", true).unwrap();
        set_resume(&t, "work", Some(false)).unwrap();
        assert_eq!(now(), (true, false));
        set_resume(&t, "work", None).unwrap();
        assert_eq!(now(), (true, true), "forgotten");
        set_resume(&t, "work", Some(true)).unwrap();
        set(&t, "resume-after-limit", false).unwrap();
        assert_eq!(now(), (false, false));
        std::fs::remove_dir_all(&t).ok();
    }
}
