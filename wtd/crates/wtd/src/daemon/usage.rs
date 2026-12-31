//! Claude and Codex account discovery + live 5h/7d usage (the endpoints Claude's `/usage` and Codex's
//! `/status` use; zero tokens).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;
use wtd_core::model::{Account, Limit};

struct AccountDir {
    name: String,
    dir: PathBuf,
    json: PathBuf,
}

/// The default login (`~/.claude`) plus every `~/.claude-accounts/<name>`.
fn account_dirs(home: &Path) -> Vec<AccountDir> {
    let mut v = vec![AccountDir { name: "default".into(), dir: home.join(".claude"), json: home.join(".claude.json") }];
    if let Ok(rd) = std::fs::read_dir(home.join(".claude-accounts")) {
        let mut extra: Vec<_> = rd
            .flatten()
            .filter(|e| e.path().is_dir())
            .map(|e| {
                let dir = e.path();
                AccountDir { name: e.file_name().to_string_lossy().into(), json: dir.join(".claude.json"), dir }
            })
            .collect();
        extra.sort_by(|a, b| a.name.cmp(&b.name));
        v.extend(extra);
    }
    v
}

fn read_json(p: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(p).ok()?).ok()
}

/// When `account`'s exhausted window resets (the later one if both are), else its 5h reset; 0 = unknown.
pub fn limit_reset(accounts: &[Account], account: &str) -> i64 {
    let Some(a) = accounts.iter().find(|a| a.name == account) else { return 0 };
    let windows = [a.five_hour.as_ref(), a.seven_day.as_ref()];
    windows
        .iter()
        .flatten()
        .filter(|l| l.used.is_some_and(|u| u >= 100.0))
        .map(|l| l.resets_at)
        .max()
        .or(a.five_hour.as_ref().map(|l| l.resets_at))
        .unwrap_or(0)
}

/// Fetch every account. `last` keeps the previous good result per account so a failed fetch (429,
/// offline, expired token) shows the last known numbers (with their old `ts`) rather than nothing.
pub fn fetch_all(home: &Path, last: &mut HashMap<String, Account>, now: i64) -> Vec<Account> {
    let mut all: Vec<Account> = account_dirs(home)
        .into_iter()
        .map(|a| {
            let email = read_json(&a.json)
                .and_then(|j| j.pointer("/oauthAccount/emailAddress").and_then(Value::as_str).map(String::from))
                .unwrap_or_default();
            let token = read_json(&a.dir.join(".credentials.json"))
                .and_then(|j| j.pointer("/claudeAiOauth/accessToken").and_then(Value::as_str).map(String::from));
            if token.as_deref() == Some("") {
                // signed out: the email and limits still on disk are the last login's
                last.remove(&a.name);
                return Account { name: a.name, nologin: true, provider: "claude".into(), ..Default::default() };
            }
            if let Some(tok) = token {
                if let Some((five, seven)) = fetch(&tok) {
                    let acct = Account { name: a.name.clone(), email, five_hour: Some(five), seven_day: Some(seven), ts: now, nologin: false, provider: "claude".into() };
                    last.insert(a.name, acct.clone());
                    return acct;
                }
            }
            if let Some(prev) = last.get(&a.name) {
                return Account { email: if email.is_empty() { prev.email.clone() } else { email }, ..prev.clone() };
            }
            from_statusline_file(&a.dir, &a.name, &email)
                .unwrap_or(Account { name: a.name, nologin: email.is_empty(), email, provider: "claude".into(), ..Default::default() })
        })
        .collect();
    all.extend(codex_dirs(home).into_iter().map(|(name, dir)| {
            let key = format!("codex:{name}");
            if let Some(acct) = fetch_codex(&dir, &key, now) {
                last.insert(key, acct.clone());
                return acct;
            }
            let logged_in = dir.join("auth.json").is_file();
            last.get(&key).cloned().filter(|_| logged_in)
                .unwrap_or(Account { name: key, nologin: !logged_in, provider: "codex".into(), ..Default::default() })
    }));
    for a in &mut all {
        drop_ended(a, now);
    }
    all
}

/// Numbers we couldn't refresh say nothing once their window is over. `resets_at` stays, for `limit_reset`.
fn drop_ended(a: &mut Account, now: i64) {
    if a.ts == now {
        return;
    }
    for l in [&mut a.five_hour, &mut a.seven_day].into_iter().flatten() {
        if l.resets_at <= now {
            l.used = None;
        }
    }
}

/// A login, however many accounts here and on linked installs are signed in to it.
#[cfg(any(windows, test))]
#[derive(Debug, PartialEq)]
pub struct Login {
    /// The newest numbers of them all.
    pub account: Account,
    /// Where it is signed in; empty when nothing is linked.
    pub places: Vec<String>,
}

/// The same as the sidebar's list (`mergeAccounts` in peers.js). Signed-out accounts are left out.
#[cfg(any(windows, test))]
pub fn logins(own: &[Account], here: &str, peers: &[wtd_core::model::PeerInfo]) -> Vec<Login> {
    use wtd_core::model::PeerState;
    let peers: Vec<_> = peers.iter().filter(|p| p.state == PeerState::Connected).collect();
    let place = |p: &wtd_core::model::PeerInfo| if p.platform.starts_with("wsl:") { "WSL".to_string() } else { p.name.clone() };
    let all = own.iter().map(|a| (a, here.to_string())).chain(peers.iter().flat_map(|p| p.accounts.iter().map(move |a| (a, place(p)))));
    let mut out: Vec<Login> = vec![];
    for (a, place) in all.filter(|(a, _)| !a.nologin) {
        let same = |l: &&mut Login| !a.email.is_empty() && l.account.email == a.email && (l.account.provider == "codex") == (a.provider == "codex");
        let Some(l) = out.iter_mut().find(same) else {
            out.push(Login { account: a.clone(), places: if peers.is_empty() { vec![] } else { vec![place] } });
            continue;
        };
        if a.ts > l.account.ts {
            l.account = a.clone();
        }
        if !peers.is_empty() && !l.places.contains(&place) {
            l.places.push(place);
        }
    }
    out
}

/// The default Codex login (`~/.codex`, when it has one) plus every `~/.codex-accounts/<name>`.
fn codex_dirs(home: &Path) -> Vec<(String, PathBuf)> {
    let mut v = vec![];
    if home.join(".codex").join("auth.json").is_file() {
        v.push(("default".to_string(), home.join(".codex")));
    }
    let mut extra: Vec<(String, PathBuf)> = std::fs::read_dir(home.join(".codex-accounts")).into_iter().flatten().flatten()
        .filter(|e| e.path().is_dir())
        .map(|e| (e.file_name().to_string_lossy().to_string(), e.path()))
        .collect();
    extra.sort();
    v.extend(extra);
    v
}

/// Live ChatGPT-plan usage for a Codex home: its primary (5h) and secondary (weekly) windows.
fn fetch_codex(dir: &Path, name: &str, now: i64) -> Option<Account> {
    let auth = read_json(&dir.join("auth.json"))?;
    let token = auth.pointer("/tokens/access_token")?.as_str()?;
    let mut req = ureq::get("https://chatgpt.com/backend-api/wham/usage")
        .set("Authorization", &format!("Bearer {token}"))
        .set("User-Agent", "codex_cli_rs")
        .timeout(Duration::from_secs(10));
    if let Some(acct) = auth.pointer("/tokens/account_id").and_then(Value::as_str) {
        req = req.set("ChatGPT-Account-Id", acct);
    }
    let j: Value = serde_json::from_str(&req.call().ok()?.into_string().ok()?).ok()?;
    let (five, seven) = codex_limits(&j);
    if five.is_none() && seven.is_none() {
        return None;
    }
    Some(Account {
        name: name.into(),
        email: j.get("email").and_then(Value::as_str).unwrap_or_default().into(),
        five_hour: five,
        seven_day: seven,
        ts: now,
        nologin: false,
        provider: "codex".into(),
    })
}

/// `rate_limit.{primary,secondary}_window` → (≤1-day window, longer window).
fn codex_limits(j: &Value) -> (Option<Limit>, Option<Limit>) {
    let (mut short, mut long) = (None, None);
    for k in ["primary_window", "secondary_window"] {
        let Some(w) = j.pointer(&format!("/rate_limit/{k}")).filter(|w| w.is_object()) else { continue };
        let lim = Limit { used: w.get("used_percent").and_then(Value::as_f64).map(f64::round), resets_at: w.get("reset_at").and_then(Value::as_i64).unwrap_or(0) };
        if w.get("limit_window_seconds").and_then(Value::as_i64).unwrap_or(0) <= 86_400 { short = Some(lim) } else { long = Some(lim) }
    }
    (short, long)
}

/// Live usage for one account config dir (Claude), or None without a login / on failure.
pub fn fetch_dir(dir: &Path) -> Option<Account> {
    let token = read_json(&dir.join(".credentials.json"))?.pointer("/claudeAiOauth/accessToken")?.as_str()?.to_string();
    let (five, seven) = fetch(&token)?;
    Some(Account { name: String::new(), email: String::new(), five_hour: Some(five), seven_day: Some(seven), ts: 0, nologin: false, provider: "claude".into() })
}

fn fetch(token: &str) -> Option<(Limit, Limit)> {
    // a test daemon (own pipe) can be pointed at a stand-in; on this computer only, as it is sent the login
    let test = std::env::var_os("WTD_PIPE").and_then(|_| std::env::var("WTD_USAGE_URL").ok()).filter(|u| u.starts_with("http://127.0.0.1:"));
    let body = ureq::get(test.as_deref().unwrap_or("https://api.anthropic.com/api/oauth/usage"))
        .set("Authorization", &format!("Bearer {token}"))
        .set("anthropic-beta", "oauth-2025-04-20")
        .set("Content-Type", "application/json")
        .timeout(Duration::from_secs(10))
        .call()
        .ok()?
        .into_string()
        .ok()?;
    let j: Value = serde_json::from_str(&body).ok()?;
    let lim = |k: &str| Limit {
        used: j.pointer(&format!("/{k}/utilization")).and_then(Value::as_f64).map(f64::round),
        resets_at: j.pointer(&format!("/{k}/resets_at")).and_then(Value::as_str).and_then(parse_rfc3339).unwrap_or(0),
    };
    let (five, seven) = (lim("five_hour"), lim("seven_day"));
    (five.used.is_some() || seven.used.is_some()).then_some((five, seven))
}

/// The statusline's cache (`rate-limits.json`), used only when there's never been a live fetch.
fn from_statusline_file(dir: &Path, name: &str, email: &str) -> Option<Account> {
    let j = read_json(&dir.join("rate-limits.json"))?;
    let lim = |k: &str| -> Option<Limit> {
        let used = j.pointer(&format!("/{k}/used")).and_then(Value::as_f64)?;
        Some(Limit { used: Some(used), resets_at: j.pointer(&format!("/{k}/resets_at")).and_then(Value::as_i64).unwrap_or(0) })
    };
    let (five, seven) = (lim("five_hour"), lim("seven_day"));
    if five.is_none() && seven.is_none() {
        return None;
    }
    let file_email = j.get("email").and_then(Value::as_str).unwrap_or("");
    Some(Account {
        name: name.into(),
        email: if email.is_empty() { file_email.into() } else { email.into() },
        five_hour: five,
        seven_day: seven,
        ts: j.get("ts").and_then(Value::as_i64).unwrap_or(0),
        nologin: false,
        provider: "claude".into(),
    })
}

/// `2026-10-03T21:00:00(.123)?(Z|±HH:MM)` → unix seconds.
pub fn parse_rfc3339(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() < 19 || b[4] != b'-' || b[7] != b'-' || (b[10] != b'T' && b[10] != b' ') {
        return None;
    }
    let n = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let (y, mo, d, h, mi, se) = (n(0..4)?, n(5..7)?, n(8..10)?, n(11..13)?, n(14..16)?, n(17..19)?);
    let mut rest = &s[19..];
    if let Some(r) = rest.strip_prefix('.') {
        rest = r.trim_start_matches(|c: char| c.is_ascii_digit());
    }
    let offset = match rest.as_bytes().first() {
        None | Some(b'Z') | Some(b'z') => 0,
        Some(&sign) if sign == b'+' || sign == b'-' => {
            let oh: i64 = rest.get(1..3)?.parse().ok()?;
            let om: i64 = rest.get(4..6)?.parse().ok()?;
            let o = oh * 3600 + om * 60;
            if sign == b'+' { o } else { -o }
        }
        _ => return None,
    };
    // days from civil (Howard Hinnant)
    let y2 = if mo <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let mp = (mo + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    Some(days * 86400 + h * 3600 + mi * 60 + se - offset)
}

#[cfg(test)]
mod tests {
    use super::{codex_limits, drop_ended, limit_reset, logins, parse_rfc3339};
    use wtd_core::model::{Account, Limit, PeerInfo, PeerState};

    #[test]
    fn old_numbers_go_when_their_window_ends() {
        let lim = |resets_at| Some(Limit { used: Some(4.0), resets_at });
        let used = |ts, now| {
            let mut a = Account { five_hour: lim(100), seven_day: lim(900), ts, ..Default::default() };
            drop_ended(&mut a, now);
            (a.five_hour.unwrap().used, a.seven_day.unwrap().used)
        };
        assert_eq!(used(50, 60), (Some(4.0), Some(4.0)));
        assert_eq!(used(50, 100), (None, Some(4.0)));
        assert_eq!(used(50, 5000), (None, None));
        assert_eq!(used(100, 100), (Some(4.0), Some(4.0)), "just fetched");
    }

    #[test]
    fn each_login_is_listed_once() {
        let a = |name: &str, email: &str, used: f64, ts| Account { name: name.into(), email: email.into(), five_hour: Some(Limit { used: Some(used), resets_at: 9 }), ts, provider: "claude".into(), ..Default::default() };
        let own = [a("default", "w@x", 90.0, 20), a("work", "w@x", 1.0, 3), Account { name: "out".into(), nologin: true, ..Default::default() }];
        let mut wsl = PeerInfo { name: "u".into(), platform: "wsl:Ubuntu".into(), state: PeerState::Connected, accounts: vec![a("default", "me@y", 8.0, 21), a("work", "w@x", 91.0, 21)], ..Default::default() };
        let show = |l: Vec<super::Login>| l.into_iter().map(|l| (l.account.email, l.account.five_hour.unwrap().used.unwrap(), l.places.join(", "))).collect::<Vec<_>>();
        assert_eq!(show(logins(&own, "Windows", &[wsl.clone()])), [("w@x".into(), 91.0, "Windows, WSL".into()), ("me@y".into(), 8.0, "WSL".into())]);
        wsl.state = PeerState::Offline;
        assert_eq!(show(logins(&own, "Windows", &[wsl])), [("w@x".to_string(), 90.0, String::new())]);
    }

    #[test]
    fn limit_reset_prefers_the_exhausted_window() {
        let lim = |used, resets_at| Some(Limit { used: Some(used), resets_at });
        let acct = |five, seven| Account { name: "default".into(), five_hour: five, seven_day: seven, ..Default::default() };
        assert_eq!(limit_reset(&[acct(lim(100.0, 10), lim(40.0, 99))], "default"), 10);
        assert_eq!(limit_reset(&[acct(lim(60.0, 10), lim(100.0, 99))], "default"), 99);
        assert_eq!(limit_reset(&[acct(lim(60.0, 10), lim(40.0, 99))], "default"), 10);
        assert_eq!(limit_reset(&[acct(None, None)], "default"), 0);
        assert_eq!(limit_reset(&[acct(lim(100.0, 10), None)], "other"), 0);
    }

    #[test]
    fn codex_windows_map_to_5h_and_7d() {
        let j: serde_json::Value = serde_json::from_str(r#"{"rate_limit":{"primary_window":{"used_percent":19,"limit_window_seconds":18000,"reset_at":5},
            "secondary_window":{"used_percent":6.4,"limit_window_seconds":604800,"reset_at":9}}}"#).unwrap();
        let (f, s) = codex_limits(&j);
        assert_eq!((f.as_ref().unwrap().used, f.unwrap().resets_at), (Some(19.0), 5));
        assert_eq!(s.unwrap().used, Some(6.0));
        assert_eq!(codex_limits(&serde_json::json!({})), (None, None));
    }

    #[test]
    fn rfc3339() {
        assert_eq!(parse_rfc3339("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_rfc3339("2026-10-03T21:00:00.123456+00:00"), Some(1791061200));
        assert_eq!(parse_rfc3339("2026-10-03T23:00:00+02:00"), Some(1791061200));
        assert_eq!(parse_rfc3339("nope"), None);
    }
}
