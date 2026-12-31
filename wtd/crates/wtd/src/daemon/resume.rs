//! Continues a session after its usage limit resets, when that is switched on (it spends the user's quota
//! while they may be away, so it is off by default).
//!
//! A session is noted when its turn dies on the limit. A little after the reset it gets one short prompt,
//! if nothing has happened since: same session, still `limited`, nothing typed (nor a half-written prompt
//! left in it), no permission question open, and usage fetched after the reset is below the limit.
//! Codex accounts take part only when ticked themselves.
//! Claude Code can also wait and continue by itself; it goes first, and then the session isn't idle.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use wtd_core::model::{Account, Worktree};
use wtd_core::protocol::HookParams;
use wtd_core::status::Status;

use super::{messages, now, usage, Daemon, Inner};
use crate::{automation::Switches, statusfile};

const TICK: Duration = Duration::from_secs(5);
/// After the reset, plus up to `STAGGER` seconds so sessions don't all start at once.
const MARGIN: i64 = 60;
const STAGGER: i64 = 45;
/// This long after it was due (the machine slept, no usage data), leave the session to the user.
const GIVE_UP: i64 = 1800;
/// Usage older than this says nothing about now.
const FRESH: i64 = 180;
/// A session that printed something this recently isn't idle.
const QUIET: i64 = 3;

const PROMPT: &str = "The usage limit has reset. Continue where you left off.";

#[derive(Default)]
pub(super) struct State {
    pub switches: Switches,
    /// worktree id → its session, stopped by the limit
    armed: HashMap<String, Armed>,
    /// Worktrees whose session is waiting for an answer to a permission question.
    asking: HashSet<String>,
    /// (worktree, reset) already continued
    sent: HashSet<(String, i64)>,
}

#[derive(Debug, Clone, PartialEq)]
struct Armed {
    session: u64,
    /// Unix seconds; 0 until known.
    resets_at: i64,
    /// [`Typing::count`] when the limit hit.
    typed: u64,
}

/// What the user has typed into a hosted session.
#[derive(Default)]
pub struct Typing {
    count: AtomicU64,
    /// Bytes typed since Enter: probably a prompt being written.
    draft: AtomicU64,
    /// Unix seconds of the last lone Esc (interrupts a turn).
    esc_at: AtomicI64,
}

impl Typing {
    pub fn note(&self, b: &[u8]) {
        if b.is_empty() || is_report(b) {
            return;
        }
        self.count.fetch_add(1, Ordering::Relaxed);
        if b == b"" {
            self.esc_at.store(now(), Ordering::Relaxed);
        }
        if b.ends_with(b"\r") && !b.ends_with(b"\x1b\r") && !b.ends_with(b"\\\r") {
            self.draft.store(0, Ordering::Relaxed);
        } else if b.starts_with(b"\x1b[200~") || !(b[0] == 0x1b || b[0] < 0x20 || b[0] == 0x7f || (b.len() == 1 && b[0].is_ascii_digit())) {
            // not keys that move around or answer a menu
            self.draft.fetch_add(b.len() as u64, Ordering::Relaxed);
        }
    }

    pub fn esc_at(&self) -> i64 {
        self.esc_at.load(Ordering::Relaxed)
    }

    pub fn count(&self) -> u64 {
        self.count.load(Ordering::Relaxed)
    }

    fn drafting(&self) -> bool {
        self.draft.load(Ordering::Relaxed) > 0
    }
}

/// Only what a terminal sends by itself: focus changes, mouse moves, answers to queries.
fn is_report(mut b: &[u8]) -> bool {
    while !b.is_empty() {
        let len = match b {
            [0x1b, b'[', rest @ ..] => {
                let Some(end) = rest.iter().position(|c| (0x40..=0x7e).contains(c)) else { return false };
                let query = matches!(rest.first(), Some(b'?' | b'>' | b'<'));
                match rest[end] {
                    b'I' | b'O' if end == 0 => {}
                    b'R' | b'n' | b't' => {}
                    b'c' | b'u' | b'y' | b'M' | b'm' if query => {}
                    _ => return false,
                }
                end + 3
            }
            [0x1b, b']' | b'P' | b'_', rest @ ..] => {
                let bell = rest.iter().position(|c| *c == 7).map(|i| i + 3);
                let st = rest.windows(2).position(|w| w == b"\x1b\\").map(|i| i + 4);
                match bell.into_iter().chain(st).min() {
                    Some(n) => n,
                    None => return false,
                }
            }
            _ => return false,
        };
        b = &b[len..];
    }
    true
}

/// Follow a session's hooks. Call with the lock held, before the worktree is updated.
pub(super) fn on_hook(inner: &mut Inner, id: &str, h: &HookParams) {
    match h.event.as_str() {
        "ask" => { inner.auto.asking.insert(id.into()); }
        "stop" => {} // also sent while a question is open
        _ => { inner.auto.asking.remove(id); }
    }
    if h.status != Status::Limited {
        inner.auto.armed.remove(id);
    } else if h.event == "limited" {
        let found = inner.sessions.iter().find_map(|(n, s)| {
            let agent = s.wt == id && !matches!(s.kind.as_str(), "review" | "ask");
            Some((*n, s.hosted.as_ref().filter(|_| agent)?.typing.count()))
        });
        match found {
            Some((session, typed)) if !inner.auto.sent.contains(&(id.to_string(), h.resets_at)) => {
                inner.auto.armed.insert(id.into(), Armed { session, resets_at: h.resets_at, typed });
            }
            _ => { inner.auto.armed.remove(id); }
        }
    }
}

/// Something else was typed into the session for the user.
pub(super) fn disarm(inner: &mut Inner, id: &str) {
    inner.auto.armed.remove(id);
}

fn due(id: &str, a: &Armed) -> i64 {
    let spread = id.bytes().fold(7i64, |h, b| (h * 31 + b as i64) % 1_000_003) % STAGGER;
    a.resets_at + MARGIN + spread
}

/// Nothing has happened in the session since the limit.
fn untouched(inner: &Inner, id: &str, a: &Armed) -> bool {
    let Some(h) = inner.sessions.get(&a.session).and_then(|s| s.hosted.as_ref()) else { return false };
    // in an open menu, Enter would pick something
    h.typing.count() == a.typed && !h.typing.drafting() && !inner.auto.asking.contains(id) && !h.pty.menu_open()
}

fn account_of(w: &Worktree) -> &str {
    w.account.as_deref().unwrap_or("default")
}

/// When this worktree's session will be continued; 0 = it won't.
pub(super) fn planned(inner: &Inner, w: &Worktree) -> i64 {
    if w.status != Status::Limited || !inner.auto.switches.resumes(account_of(w)) {
        return 0;
    }
    inner.auto.armed.get(&w.id).filter(|a| a.resets_at > 0 && untouched(inner, &w.id, a)).map_or(0, |a| due(&w.id, a))
}

#[derive(Debug, PartialEq)]
enum Next {
    Wait,
    /// The account is (still, or again) at a limit that resets then.
    Until(i64),
    Drop,
    Send,
}

fn next(id: &str, a: &Armed, account: Option<&Account>, now: i64) -> Next {
    let exhausted = |u: &Account| [&u.five_hour, &u.seven_day].into_iter().flatten().any(|l| l.used.is_some_and(|p| p >= 100.0));
    if a.resets_at == 0 {
        // the message didn't say: the account's own numbers do, once they show the limit
        return match account.filter(|u| exhausted(u)).map(|u| usage::limit_reset(std::slice::from_ref(u), &u.name)) {
            Some(t) if t > now => Next::Until(t),
            _ => Next::Wait,
        };
    }
    let late = now - due(id, a);
    if late < 0 {
        return Next::Wait;
    }
    if late > GIVE_UP {
        return Next::Drop;
    }
    match account.filter(|u| u.ts > a.resets_at && now - u.ts <= FRESH && (u.five_hour.is_some() || u.seven_day.is_some())) {
        None => Next::Wait,
        Some(u) if exhausted(u) => match usage::limit_reset(std::slice::from_ref(u), &u.name) {
            t if t > now => Next::Until(t),
            _ => Next::Wait,
        },
        Some(_) => Next::Send,
    }
}

pub(super) async fn run(d: Arc<Daemon>) {
    let mut t = tokio::time::interval(TICK);
    let mut n = 0u32;
    loop {
        t.tick().await;
        n += 1;
        if n.is_multiple_of(12) {
            reload(&d);
        }
        let armed: Vec<String> = d.lock().auto.armed.keys().cloned().collect();
        for id in armed {
            step(&d, &id);
        }
    }
}

/// Re-read the switches, and refresh the rows whose label they decide.
pub(super) fn reload(d: &Arc<Daemon>) {
    let s = Switches::load(&d.dev);
    let mut inner = d.lock();
    if inner.auto.switches != s {
        inner.auto.switches = s;
        let limited: Vec<Worktree> = inner.worktrees.values().filter(|w| w.status == Status::Limited).cloned().collect();
        for w in limited {
            d.upsert(&mut inner, w);
        }
    }
}

fn step(d: &Arc<Daemon>, id: &str) {
    let mut inner = d.lock();
    let Some(a) = inner.auto.armed.get(id).cloned() else { return };
    let Some(w) = inner.worktrees.get(id).cloned().filter(|w| w.status == Status::Limited) else { return };
    let account = account_of(&w);
    let next = next(id, &a, inner.accounts.iter().find(|u| u.name == account), now());
    let next = match next {
        Next::Send if !inner.auto.switches.resumes(account) || !untouched(&inner, id, &a) => Next::Drop,
        n => n,
    };
    match next {
        Next::Wait => return,
        Next::Until(t) => {
            if inner.auto.sent.contains(&(id.to_string(), t)) {
                inner.auto.armed.remove(id);
            } else {
                inner.auto.armed.insert(id.into(), Armed { resets_at: t, ..a });
            }
        }
        Next::Drop => { inner.auto.armed.remove(id); }
        Next::Send => {
            let Some(h) = inner.sessions.get(&a.session).and_then(|s| s.hosted.clone()) else { return };
            // the file is what the session's own hooks write: it may be ahead of us
            if now() - h.last_output.load(Ordering::Relaxed) < QUIET || statusfile::read(Path::new(&w.path)).status != Status::Limited {
                return;
            }
            inner.auto.armed.remove(id);
            inner.auto.sent.insert((id.into(), a.resets_at));
            eprintln!("[{}] the usage limit reset: continuing {id}", now());
            messages::type_prompt(h.pty.clone(), PROMPT.into());
        }
    }
    d.upsert(&mut inner, w); // its label changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use wtd_core::model::Limit;

    fn account(ts: i64, five: f64, resets: i64, seven: f64) -> Account {
        Account { name: "default".into(), ts, five_hour: Some(Limit { used: Some(five), resets_at: resets }), seven_day: Some(Limit { used: Some(seven), resets_at: 90_000 }), ..Default::default() }
    }

    #[test]
    fn waits_for_the_reset_and_for_fresh_usage_below_the_limit() {
        let a = Armed { session: 1, resets_at: 10_000, typed: 0 };
        let at = due("r/a", &a);
        assert!((10_060..10_060 + STAGGER).contains(&at));
        let ok = account(10_050, 1.0, 28_000, 40.0);
        assert_eq!(next("r/a", &a, Some(&ok), at - 1), Next::Wait);
        assert_eq!(next("r/a", &a, Some(&ok), at), Next::Send);
        assert_eq!(next("r/a", &a, None, at), Next::Wait);
        assert_eq!(next("r/a", &a, Some(&account(9_990, 1.0, 28_000, 40.0)), at), Next::Wait, "from before the reset");
        assert_eq!(next("r/a", &a, Some(&ok), at + FRESH + 60), Next::Wait, "too old");
        assert_eq!(next("r/a", &a, Some(&account(at, 0.0, 0, 100.0)), at), Next::Until(90_000), "the weekly limit holds");
        assert_eq!(next("r/a", &a, Some(&account(at, 100.0, 10_000, 1.0)), at), Next::Wait, "not reset yet after all");
        assert_eq!(next("r/a", &a, Some(&account(at + 1801, 1.0, 0, 1.0)), at + 1801), Next::Drop);
    }

    #[test]
    fn an_unknown_reset_comes_from_the_exhausted_window() {
        let a = Armed { session: 1, resets_at: 0, typed: 0 };
        assert_eq!(next("r/a", &a, Some(&account(5, 60.0, 500, 10.0)), 10), Next::Wait);
        assert_eq!(next("r/a", &a, Some(&account(5, 100.0, 500, 10.0)), 10), Next::Until(500));
    }

    #[test]
    fn terminal_chatter_is_not_typing() {
        let t = Typing::default();
        for auto in ["\x1b[I", "\x1b[O", "\x1b[12;40R", "\x1b[?62;22c", "\x1b[?1u", "\x1b[<35;10;4M", "\x1b]11;rgb:00/00/00\x07", "\x1b]10;x\x1b\\", "\x1b[I\x1b[?1;2c", "\x1bP>|x\x1b\\"] {
            t.note(auto.as_bytes());
        }
        assert_eq!((t.count(), t.drafting()), (0, false));
        for key in ["\x1b[A", "\x1b", "1", "\r"] {
            t.note(key.as_bytes());
        }
        assert_eq!((t.count(), t.drafting()), (4, false), "answering a menu leaves no draft");
        t.note(b"half a though");
        assert!(t.drafting());
        t.note(b"\x1b\r");
        assert!(t.drafting(), "a new line in the prompt");
        t.note(b"\r");
        assert!(!t.drafting());
        t.note(b"\x1b[200~pasted\x1b[201~");
        assert!(t.drafting());
    }
}
