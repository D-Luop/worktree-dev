//! What wtd does by itself, each with an off switch (`config.json` → `automation`):
//!
//!   wtd automation [ls]                 the switches, as JSON for scripts
//!   wtd automation set <name> on|off
//!
//! The daemon reads the switches when they are set here, and every minute for edits made by hand.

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
const ALL: [Switch; 4] = [DONE_ON_MERGE, RESUME, DAILY_LOG, SUMMARIES];

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Switches {
    pub done_on_merge: bool,
    pub resume_after_limit: bool,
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
        Switches { done_on_merge: on(&DONE_ON_MERGE), resume_after_limit: on(&RESUME), daily_log: on(&DAILY_LOG), summaries: on(&SUMMARIES) }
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
    })
}

pub fn main(args: &[String]) -> Result<i32> {
    use std::io::IsTerminal;
    let dev = paths::dev_root()?;
    let a: Vec<&str> = args.iter().map(String::as_str).filter(|a| *a != "--json").collect();
    match a.as_slice() {
        [] | ["ls"] => {
            let now = Switches::load(&dev).values();
            if a.len() == args.len() && std::io::stdout().is_terminal() {
                for (s, on) in ALL.iter().zip(now) {
                    println!("{:<4} {:<21} {}", if on { "on" } else { "off" }, s.name, s.what);
                }
                return Ok(0);
            }
            settings::out(Value::Object(ALL.iter().zip(now).map(|(s, on)| (s.key.to_string(), json!(on))).collect::<Map<_, _>>()))
        }
        ["set", name, v @ ("on" | "off")] => {
            set(&dev, name, *v == "on")?;
            if let Ok(Some(mut c)) = Client::connect() {
                let _ = c.request(method::AUTOMATION_REFRESH, json!({})); // an older daemon picks it up on restart
            }
            settings::out(json!({ "ok": true }))
        }
        _ => bail!("usage: wtd automation [ls] | set <{}> on|off", ALL.map(|s| s.name).join("|")),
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
}
