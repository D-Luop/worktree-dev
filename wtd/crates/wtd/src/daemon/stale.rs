//! Ends a `working` turn that ended without a Stop hook: an Esc interrupt, a crash, a killed agent, a
//! lost hook call, or a session resumed after one of those (it idles at the prompt and fires nothing).
//!
//! A hosted agent redraws its spinner and timer every second while a turn runs, tool calls included,
//! and prints nothing while it waits at the prompt. So a hosted session that is `working` but has
//! printed nothing and run no hook for a while is idle.

use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use wtd_core::status::{apply, Event, Status};

use super::{messages, now, Daemon};
use crate::{paths, statusfile};

const TICK: Duration = Duration::from_secs(5);
const QUIET_TURN: i64 = 60;
/// After an Esc typed since the last hook: an interrupted turn redraws once, then goes quiet.
const QUIET_AFTER_ESC: i64 = 5;

/// Has a hosted session's turn ended? All times are unix seconds (0 = never).
pub fn turn_over(now: i64, last_output: i64, last_hook: i64, esc_at: i64) -> bool {
    let quiet = now - last_output.max(last_hook);
    quiet >= QUIET_TURN || (esc_at > last_hook && quiet >= QUIET_AFTER_ESC)
}

/// Apply [`Event::Idle`] to the worktree's status. Returns whether it changed.
pub(super) fn settle(d: &Arc<Daemon>, id: &str, why: &str) -> bool {
    let root = d.lock().worktrees.get(id).map(|w| PathBuf::from(&w.path)).unwrap_or_else(|| paths::worktree_root(&d.dev, id));
    let old = statusfile::read(&root);
    let new = apply(old, &Event::Idle);
    if new == old {
        return false;
    }
    if let Err(e) = statusfile::write(&d.dev, id, &root, old, new) {
        eprintln!("[{}] {id}: writing status: {e}", now());
        return false;
    }
    eprintln!("[{}] {id}: {why}: working → {}", now(), new.status.as_str());
    let mut inner = d.lock();
    if let Some(mut w) = inner.worktrees.get(id).cloned() {
        w.status = new.status;
        w.last_activity = now();
        d.upsert(&mut inner, w);
    }
    true
}

pub(super) async fn run(d: Arc<Daemon>) {
    let mut t = tokio::time::interval(TICK);
    loop {
        t.tick().await;
        let n = now();
        let idle: Vec<String> = {
            let inner = d.lock();
            inner
                .sessions
                .values()
                .filter(|s| s.kind == "agent")
                .filter_map(|s| Some((s.wt.clone(), s.hosted.clone()?)))
                .filter(|(wt, h)| {
                    inner.worktrees.get(wt).is_some_and(|w| {
                        w.status == Status::Working
                            && turn_over(n, h.last_output.load(Ordering::Relaxed), w.last_activity, h.typing.esc_at())
                    })
                })
                .map(|(wt, _)| wt)
                .collect()
        };
        for id in idle {
            if settle(&d, &id, "turn over without a Stop") {
                messages::deliver_next(&d, &id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn busy_turn_stays_working() {
        // a long build: the spinner keeps printing, no hooks for minutes
        assert!(!turn_over(1000, 999, 400, 0));
        // a hook just ran, nothing printed lately
        assert!(!turn_over(1000, 500, 990, 0));
        // Esc typed, but the turn still prints (e.g. Esc closed a menu)
        assert!(!turn_over(1000, 998, 400, 990));
        // Esc before the last hook says nothing about this turn
        assert!(!turn_over(1000, 990, 950, 900));
    }

    #[test]
    fn quiet_turn_is_over() {
        assert!(turn_over(1000, 1000 - QUIET_TURN, 900, 0));
        assert!(turn_over(1000, 0, 0, 0), "resumed, never printed or hooked");
        assert!(turn_over(1000, 994, 950, 993), "interrupted: quiet since the redraw after Esc");
    }
}
