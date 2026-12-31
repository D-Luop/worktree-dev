# Using WorkTreeDev from the Claude Desktop app

The Claude Desktop app's **Code** tab runs Claude Code sessions in a GUI: a sessions sidebar, a diff
card, a browser/preview pane and connectors. It is a second way to drive the fleet, next to the
daemon-hosted terminal sessions. Each Desktop session works in a **wtd worktree folder**, and wtd
still owns the worktrees, the branches, the conventions and the roster.

## Why it works

A Desktop local session loads the same configuration as the `claude` CLI
([desktop docs](https://code.claude.com/docs/en/desktop.md), "Shared configuration"):

| What | Where it comes from | In Desktop |
|---|---|---|
| Working rules | the worktree's `CLAUDE.md`, seeded by `agent` | ✓ |
| Skills (`/pr`, `/done`, `/blueprint`, …) | the worktree's `.claude/skills`, refreshed on every `agent` open | ✓ |
| Customizations (agents, commands, rules, hooks) | `.wtd/custom` layers applied into the worktree | ✓ |
| Status hooks | `~/.claude/settings.json` → `wtd hook <event>`, which maps the session's `cwd` to its worktree | ✓ roster glyphs update |
| Fleet tools (`fleet_*`, `preset_*`) | the `wtd` MCP server in `~/.claude.json` | ✓ |
| Linked ticket | `github-issue-spec.md` in the worktree | ✓ (refreshed by the daemon) |
| Repo hooks, commit-msg and guardrail git hooks | the repo's git config | ✓ |

The status hooks act only on folders under `<dev>/worktrees/`. A session anywhere else is ignored.

## Setup (once)

1. Install WorkTreeDev as usual ([README-windows.md](../README-windows.md)) and start the daemon.
2. Sign in to Claude Desktop with the account that `~/.claude` (wtd's `default` account) uses. Desktop
   reads only the default config dir, so the other wtd accounts aren't available there.
3. Put `%USERPROFILE%\.local\bin` on your **user** PATH (System Properties → Environment Variables),
   then quit and reopen Desktop. Desktop doesn't read shell profiles, and `install.sh` adds the shims
   to PATH only in `~/.bashrc`. Skills call `agent pr`, `agent done` and `preview` through those shims.
4. In Desktop → Settings → Code, leave **Worktree** off for these sessions (see below).

## Daily flow

1. **Create the worktree with wtd**, not Desktop. Use New Session in VS Code, or run this from a
   terminal:

   ```bash
   agent <slug> <branch-name> --no-claude [--issue-file <md>] [ref…]
   ```

   `--no-claude` does all the setup (branch, `CLAUDE.md`, skills, customizations, ticket, refs) but
   doesn't start a terminal session.
2. **Open it in Desktop.** Run this from the worktree:

   ```bash
   cd <dev>/worktrees/<slug>/<branch-name> && claude --desktop
   ```

   You can also open the folder directly: Code tab → folder menu → **Open a folder**.
3. Work as usual. `/blueprint`, `/commit`, `/pr` and `/done` behave the same. The roster row turns
   working, then your turn, then PR-ready. Desktop's Changes card and the VS Code Changes panel show
   the same diff.
4. **Re-run `agent <slug> <name> --no-claude` after changing presets or templates.** It re-applies
   skills and customizations to an existing worktree. Desktop doesn't trigger that refresh by itself.

## Moving a session between terminal and Desktop

Sessions move by **session id** (CLI ≥ 2.1.285):

- **Terminal → Desktop:** type `/desktop` in the running session, or run
  `claude --desktop --resume <id>` from the worktree. wtd's id for a worktree is in
  `.wtd/state/session-ids/`.
- **Desktop → terminal:** the conversation stays in the same transcript, so reopening the worktree from
  the roster (`claude --resume <id>`) continues it.

**Run one agent per worktree at a time.** Before handing a session to Desktop, end the daemon-hosted
session (the roster's *end session* action, or `agent stop <slug> <name>`). Otherwise two agents edit
the same folder.

This only works for the `default` account. A worktree whose session runs under another wtd account has
its transcript in that account's `CLAUDE_CONFIG_DIR`, and Desktop can't see it.

## What doesn't carry over

| Feature | Terminal session | Desktop |
|---|---|---|
| Per-worktree account (`--account`, `account switch`) | ✓ | default account only |
| `WTD_SESSION` / `WTD_WORKTREE` env, custom `tools/` on PATH | set by `agent` | not set |
| Session survives VS Code reloads / daemon hosting | ✓ | Desktop owns the process |
| `claude-pace` statusline | ✓ | not rendered |
| Roster click → focus the session | ✓ | opens a *terminal* session; use Desktop's sidebar instead |
| Turn-end bell / tab badge | ✓ | Desktop's own notifications |

## Gotchas

- **Desktop's Worktree toggle** creates `<project>/.claude/worktrees/<name>` on its own branch. That folder
  isn't under `<dev>/worktrees/`, so wtd ignores it: no roster row, no seeded `CLAUDE.md`, no
  guardrails. Use `agent … --no-claude` for any work you want on the roster.
- **Don't open a bare repo or the dev root for feature work.** A session in the dev root is the
  *assistant* (`DEV_ID`), and its status lands on the assistant row.
- **Hooks run through Git Bash.** Install Git for Windows. If Git Bash isn't on the default path, set
  `CLAUDE_CODE_GIT_BASH_PATH`.
- **Permission modes** are chosen per session in Desktop (Shift+Tab doesn't cycle them). The
  `~/.claude/settings.json` rules wtd installs still apply, such as read-only access to `refs/`.

## Unverified

- Whether Desktop's Bash tool sources `~/.bashrc`. If it does, step 3 of Setup isn't needed for tool
  calls.
- Whether the `WorktreeCreate` hook fires for Desktop's Worktree toggle. If it does, it could hand the
  job to `agent`.
