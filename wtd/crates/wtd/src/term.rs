//! `wtd term [n|all]`: what the user ran in this worktree's shell (the `sh · <slug>/<name>` terminal in
//! VS Code's bottom panel) and what it printed, so an agent can read it instead of asking for a paste.
//! The extension records that one terminal to [`LOG`] (`termlog.js`): size-capped, never in git, off with
//! `claudeStatus.shellLog: false`.

use anyhow::{bail, Context, Result};

use crate::paths;

pub const LOG: &str = ".claude/term.log";
const DEFAULT_LINES: usize = 200;

fn last_lines(text: &str, n: Option<usize>) -> String {
    let lines: Vec<&str> = text.trim_end().lines().collect();
    lines[lines.len().saturating_sub(n.unwrap_or(lines.len()))..].join("\n")
}

pub fn main(args: &[String]) -> Result<i32> {
    let n = match args.first().map(String::as_str) {
        None => Some(DEFAULT_LINES),
        Some("all") => None,
        Some(n) => Some(n.parse().ok().filter(|n| *n > 0).context("usage: wtd term [<lines>|all]")?),
    };
    let dev = paths::dev_root()?;
    // the agent may have cd'd elsewhere: its session's worktree wins
    let own = std::env::var("WTD_WORKTREE").ok().filter(|i| i.contains('/')).map(|id| paths::worktree_root(&dev, &id));
    let root = match own.filter(|p| p.is_dir()) {
        Some(p) => p,
        None => paths::resolve_worktree(&dev, &std::env::current_dir()?).context("not inside a worktree")?.root,
    };
    match std::fs::read(root.join(LOG)) {
        Ok(b) if !b.trim_ascii().is_empty() => println!("{}", last_lines(&String::from_utf8_lossy(&b), n)),
        _ => bail!("nothing recorded yet. Commands are recorded when the user runs them in this worktree's `sh · …` terminal in VS Code's \
            bottom panel (needs shell integration, which a WSL shell opened from Windows doesn't have; off with `claudeStatus.shellLog`)"),
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_the_last_lines() {
        assert_eq!(last_lines("a\nb\nc\n\n", Some(2)), "b\nc");
        assert_eq!(last_lines("a\nb\n", Some(9)), "a\nb");
        assert_eq!(last_lines("a\nb\n", None), "a\nb");
    }

    #[test]
    fn the_log_stays_out_of_git() {
        assert!(crate::repos::WORKTREE_LOCAL.contains(&LOG));
    }
}
