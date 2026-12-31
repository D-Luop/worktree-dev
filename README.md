# WorkTreeDev

Run a fleet of Claude Code and Codex agents in parallel across several repos, with **one git
worktree and one agent session per branch**. Everything is driven from one VS Code window on the
dev root. Each repo is stored once as a bare clone.

```
<dev>/                                # e.g. D:\dev\worktree-dev (this repo)
├── repos/<slug>/.bare                # one bare clone per repo
├── worktrees/<slug>/<name>           # working copies, one per branch
├── worktrees/<slug>/archive/<name>   # archived (parked) worktrees
├── refs/<slug>/<branch>              # read-only reference checkouts for agents
├── wtd/                              # the Rust daemon + CLI (wtd.exe)
└── .wtd/                             # hooks, skills, VS Code extension, installer, state
```

## Platforms

| Platform | How it runs | Setup |
|---|---|---|
| **Windows** (primary) | `wtd.exe` is a background daemon plus CLI. Sessions are hosted in pseudo-consoles, so they survive VS Code reloads. The VS Code extension talks to the daemon over a named pipe. | [README-windows.md](README-windows.md) |
| Linux / WSL / macOS | The original bash tooling: one tmux session per worktree, with diff and commit panes. | `make install` |
| Linux / WSL, **preview** | The same daemon, CLI and panel as Windows, built natively. So far only as a side-by-side install; not tried on macOS. | [below](#side-by-side-install) |

### Windows and WSL from one place

Each side can have its own WorkTreeDev, with its own daemon. Connect them and either one lists and drives
both sides' sessions:

```
wtd peer detect            # the other installs on this machine
wtd peer add windows       # or the name `detect` gave
```

On Windows, Settings → *WSL* has a switch per distro instead (`wtd peer on <distro>`, `wtd peer off <name>`).
Turning it on installs WorkTreeDev there if needed. From then on its daemon starts, stops, restarts and
updates with the Windows one (a stop keeps trying for three minutes while WSL doesn't answer); `wtd daemon stop --here` leaves it running. Stopping it from inside WSL doesn't
touch Windows.

From WSL, Settings → *Other side* does the same as the commands above. The other side's worktrees show up with a badge, as
`<slug>@<peer>/<name>` on the command line; *New Session* offers it as a platform, and
`wtd agent <slug>@<peer> <name>` creates one there. Add each side on the other if both should see everything, or if
agents should be able to answer each other. How it works, and what doesn't cross over:
[docs/design/peers.md](docs/design/peers.md).

### Side-by-side install

An isolated install keeps everything in one folder, so it can run next to another worktree-dev without
either noticing: its own daemon, its own VS Code extension, its own commands. It writes nothing to
`~/.local/bin`, `~/.claude/settings.json` or your shell profile. Sessions get its hooks in place of your
global ones; your other Claude settings still apply.

```sh
cargo build --release --manifest-path wtd/Cargo.toml
wtd/target/release/wtd setup --isolated next --dev-root ~/wtd-next   # again to update it
code --install-extension ~/wtd-next/worktree-dev-next.vsix
code -n ~/wtd-next
```

The panel (*Dev workflow summary (next)*) only appears in windows opened on that folder. In a shell, its
commands are in `~/wtd-next/.wtd/commands`. To remove it, run `wtd/target/release/wtd setup --uninstall --dev-root ~/wtd-next`,
adding `--keep-data` to keep its repos and worktrees.

On Windows, choose *Side by side* in Setup; the default is a main install, which replaces another worktree-dev.
It doesn't update itself: click *Update* in Settings → Updates (or run `wtd update setup`). That brings the
side-by-side installs you connected in WSL to the newest version, then this one, in the background, and restarts
the daemons. Live sessions are interrupted, then resumed. `wtd peer update <name>` does just the WSL part.

The command names are the same on both: `agent`, `archive`, `review`, `ask`, `account`, `ref`, and
so on. On Windows each one is a `wtd.exe` subcommand (`wtd agent …`), with `~/.local/bin` shims so
the plain names work too.

### Moving from another install

**Settings → Migrate** (or `wtd migrate link <dir>`) shows another install's worktrees here, active and
archived. They stay in the folder they are in: Claude files each conversation under the folder it ran in,
so moving one would lose its history. The other install keeps working and shares each worktree's
conversation, so close a session there before opening it here. Boards, base branches and the repos folder
are taken over where you haven't set your own. **Undo** forgets the folder and touches nothing in it.

### Separate GitHub logins

`config.json` → `ghConfigDirs: { "<owner>": "~/.config/gh-other" }` runs `gh` for that owner's repos and
boards with that login's `GH_CONFIG_DIR`, in the sidebar, the CLI and the sessions themselves.

### Separate git identities

For two git identities on one computer, say personal and work, that must never mix. Off until you add one, in
**Settings → Identities** or:

```sh
wtd identity detect              # proposes them from your git and gh setup; --apply saves
wtd identity set personal --email me@home.example --owner my-login --owner bitbucket.org/my-team
wtd identity check               # what every repo would commit and push as, and what is wrong
```

An owner is a login or organization, optionally with its host (`bitbucket.org/my-team`), one repo
(`my-login/that-one`), or a whole host. A repo belongs to the identity that owns its `origin`. Then:

- **Commit:** refused unless author and committer are that identity. An amended or cherry-picked commit may keep
  someone else as its author, but not your other identity.
- **Push:** refused to another identity's owner, by the address git really pushes to, and when a new commit or tag
  carries another identity's email. Other people's commits pass.
- **Sessions** use the identity's email, and its `--ssh-key`, `--gh-config-dir` and `--claude-account` if set. Another
  Claude account asks once per worktree; with nobody to ask it is refused, unless you pass `--any-account`.
  `ghConfigDirs` and `reviewAccounts` win over the identity's.
- **An owner no identity has:** a note. `wtd identity strict on` refuses instead.

Every refusal prints the command that fixes it. The checks are git hooks in your repos. A clone shared with another
install, or with hooks of its own, isn't changed: there they run inside sessions only, before the repo's own hooks, and need
git 2.31. The shell under a session isn't one of those. `git push --no-verify` skips the push check, `rebase` picks
are only checked for the committer until the push, and worktrees that Windows opens inside WSL aren't checked.

## What you get (Windows)

**The fleet panel** (Explorer → *Dev workflow summary*) is a session list modelled on the Claude
extension's:

- **Search** by name, branch, plan or account. Filter by status, or show **Active** (live) sessions
  only.
- **Groups** that you create, rename, reorder and collapse. Drag rows between groups.
- **Rows** show a status glyph, `↑n` for unpushed commits, `●` when there are uncommitted changes,
  the account or Codex badge, and pending agent messages. Click a row to open its session. Hover
  for actions: end session, archive, delete, switch account, *Commits & diffs*, and *Move to
  group…*.
- **Account usage:** 5-hour and 7-day limit bars for every Claude account, plus a pinned
  **assistant** row (a durable session in the dev root that helps manage the fleet).
- **Start/Stop daemon** toggle. A tray icon does the same and can open the VS Code window. It also shows when a new
  version is out, with *What's new* and *Update* buttons.

**New Session** is in the Command Palette (`Ctrl+Shift+P`, or `Ctrl+P` then `>`), as
*WorkTreeDev: New Session*:

1. Pick the account, showing live usage for Claude and Codex.
2. Pick the repo, or paste an issue or PR link (`https://github.com/owner/repo/issues/123`, `/pull/123`
   or `owner/repo#123`) and choose *Start on owner/repo#123*. That skips step 3. If WorkTreeDev doesn't
   have the repo yet, it clones it first under a name you can edit. *Add a repository…* clones a GitHub
   URL, `owner/repo` or any git URL from here, and *New local repo…* makes an empty one, so you don't
   need Settings.
3. Pick an issue from the repo's GitHub Issues or from its Project board (yours first), or start a
   blank session or an existing branch. You can paste an issue or PR link here too, even one from
   another repo.
4. Name the branch. For an issue it's proposed as `fix/123-…`, `docs/123-…` or `feat/123-…` from its
   labels.

The chosen issue is seeded into the worktree's `CLAUDE.md` and linked as its ticket. If the repo's
Project source names a "started" column, the card moves there.

**The Changes panel** is in VS Code's right sidebar, next to the focused session's Claude chat, and shows
its commits and diff:

- Uncommitted changes come first, then the branch's commits; pick any one to see its diff.
- Diffs show inline or side-by-side, with syntax colors, word-level highlights, line numbers and collapsible files.
- It updates live as the agent edits files, and follows whichever session you focus.
- Commit SHAs printed in a session's terminal open that commit here.
- **Whole branch** shows everything the branch changes in one diff, as its PR would.
- You can filter files by path, or open any file in VS Code's own diff editor (a WSL worktree's files too, to
  read and edit). The **generated** and **tests** switches above the files hide or show those; generated files,
  recognised the way GitHub does (`linguist-generated` included), start hidden. Lines that are only a comment can be hidden, and long lines wrapped.
- The branch is compared with its PR's base, else the branch it was started from (or last reset to), else the
  repo's setting. Click the base above the commits to choose another; that is kept in the worktree's
  `.claude-base`. `wtd changes`, `wtd pr` and `wtd review --main` go by the same branch.
- **Ctrl+F** searches the file or document on show; Enter and Shift+Enter step through the matches.

Beside the diff it has a tab for the **plan** and one per **preview**, both plain markdown files in the
worktree, rendered and refreshed as they change:

- **Plan:** `.claude/plans/active-plan.md`. Ticking a checkbox writes it to the file; *Start* on a step hands
  it to the session.
- **Previews:** `.claude/previews/*.md`, text for you to read or copy out. *Copy* takes the markdown source;
  *Hide* moves the file to `.claude/previews/hidden/`.
- **Mockups:** `.claude/previews/*.html`, or any file staged with `preview`, in a sandboxed frame. Agents
  write one only when you ask for a visual mockup.

If you close the sidebar, it comes back the next time you focus a session. To turn it off, set
`claudeStatus.changesPanel` to `false`.

**Each session also gets a shell.** A plain terminal in the worktree sits in VS Code's bottom panel, under
the chat. Worktrees share one: it changes folder when you switch sessions. A shell that is running something
stays with its worktree, and another opens. For a separate shell per worktree, or none, see Settings →
Terminals (`claudeStatus.sharedShell`, `claudeStatus.sessionShell`).
What you run there is recorded in the worktree's `.claude/term.log`, so you can tell the agent "look at that error"
instead of pasting it (`wtd term`). The log holds commands and output as shown, stays on this machine and out
of git, and keeps only the recent part. To turn it off, set `claudeStatus.shellLog` to `false`. A WSL worktree's
shell opened from Windows isn't recorded.

**Each worktree shows what it cost.** The figure on its row is its Claude tokens, subagents included, at API list
prices; a Claude subscription isn't billed per token. The Resources page breaks it down by day, model and kind of
token, and `wtd tokens` prints it. A worktree on another connected install needs this version there too.

**Archiving or deleting a worktree releases it first.** Its session and shell terminals close, along
with any editors or diffs open on its files, so nothing holds the folder (on Windows, an open handle
blocks the move or delete). This also happens when the archive or delete comes from a terminal or
the assistant: the daemon tells VS Code to let go before it touches the folder.

**Worktree Changes** (Explorer, collapsed by default) is a native tree of the same uncommitted
changes and commits:

- Files open in VS Code's own diff editor.
- *Open All Changes* shows a whole commit in the multi-diff editor.
- A beaker toggle hides test files.

**Settings** (gear icon, or *WorkTreeDev: Open Settings*):

- add, clone or remove repos, or point at a **repos folder** (below)
- link each repo to GitHub and choose its issue source, either **repo issues** or a **Project (v2)
  board**
- keep **git identities** apart ([above](#separate-git-identities))
- set **PR guardrails**, for every repo or per repo (below)
- manage your **customizations** (below)
- log Claude and Codex accounts in and out
- set which account each role uses (dev sessions, reviews, assistant)
- check installed tools and GitHub scopes, and the daemon and tray

**Repos folder (optional):** instead of registering each repo, point Settings at the folder where you
keep your git clones. Every clone in it, or one subfolder down, becomes a repo, and worktrees are cut
straight off the clone. Registered repos keep working alongside it; a registered name wins over a
clone with the same name.

On Windows the folder can be inside a WSL distro (**WSL folder…**). Worktrees of those repos are cut from
your clones there and always run in that distro.

**Signing in to accounts:** Settings → Accounts shows a sign-in link you can open in any browser or profile it
finds, or copy to another device. For Claude, paste the code you get back. Codex works the other way
round: it gives you a code to enter on the page.

**Linked ticket on disk:** a worktree can be linked to a GitHub issue or PR. New Session links the
issue you pick or paste; the roster's ticket button links anything else, and the PR for the worktree's branch
is found automatically. The linked item is written to `github-issue-spec.md` in the worktree:

- its description and comments
- the related PRs, with their reviews and **inline review comments** (`file:line`, the diff hunk, and
  whether the thread is resolved)

The agent reads that file instead of calling `gh`. The daemon refreshes it every 5 minutes while the
session is live, and the file is git-ignored.

**PR guardrails:** checks a worktree must pass before it can be marked PR-ready.

- **Preflight commands** run in the worktree, for example a build and tests.
- **A clean tree:** no uncommitted changes.
- **Pushed:** the branch is pushed to its upstream.
- **Blocked branches** can never be pushed. This is enforced by a git pre-push hook, so it applies to
  every push: the agent's, yours, or a tool's.

`agent pr`, which `/pr` runs, refuses unless the current commit passed preflight. It runs preflight
itself first when it hasn't. Turn guardrails on per repo, or as defaults for all repos.

**Presets (customizations):** what every Claude and Codex session gets, kept in `.wtd/custom/`
(yours, not in git) and edited in Settings → Customizations or with `wtd custom`. Layers stack, and a
later item with the same name wins:

| Layer | Folder |
|---|---|
| built-in | the shipped skills (`.wtd/templates/.claude/skills`) |
| every repo | `.wtd/custom/` |
| a platform | `.wtd/custom/platforms/<windows\|wsl\|linux\|mac>/` |
| one repo | `.wtd/custom/repos/<slug>/` |
| one repo on a platform | `.wtd/custom/repos/<slug>/platforms/<os>/` |

Each layer can hold:

- **Skills:** `skills/<name>/SKILL.md`, for Claude (`.claude/skills`, called with `/name`) and Codex
  (`.agents/skills`, called with `$name` or picked from `/skills`)
- **Subagents · commands · rules:** `agents/<name>.md` · `commands/<name>.md` · `rules/<name>.md`. For Codex,
  a command becomes a skill (`$name`) and its instructions list the rules; subagents are Claude only
- **Tools on the session's PATH:** `tools/`
- **CLAUDE.md additions:** `CLAUDE.md`
- **Codex instructions:** `AGENTS.md`, written to `AGENTS.override.md` with the repo's own AGENTS.md
  and a pointer to CLAUDE.md (so tracked files are never edited)
- **Claude hooks:** `hooks.json`
- **Disabled items:** `disabled`, one `<kind>/<name>` per line (e.g. `skills/blueprint`)
- **Env files for new worktrees:** `env/` (repo layers)

They're applied every time a session opens (`wtd custom apply --all` for open ones). Files a repo
tracks are never overwritten, and items removed from a layer are removed from worktrees.
`wtd custom effective <slug>` shows what a repo gets and from which layer. Agents can read that
(`preset_list`) and **propose** changes (`preset_propose`); nothing is written until you accept it
in VS Code (with a diff) or with `wtd custom accept <id>`.

A WorkTreeDev inside WSL that Windows is connected to also uses the Windows side's skills, subagents,
commands, rules, tools and instructions, so you add them once. Its own copy of an item wins. Hooks and
env files stay on the side they were made for.

**Docs:** a local site for documents, proposals, reports and trackers, served by the daemon at
`http://localhost:8091/` (this machine only).

- Each document is a folder, `docs/<slug>/index.html`, or `docs/<group>/<slug>/` for a set of them. Files
  next to it are served too, and pages work without `.html`.
- They share one stylesheet and script: collapsible sections, expandable rows, filters, highlighted code.
- **Tracked tables** are edited in the page (statuses, owners, dates, notes, added rows). The values are
  saved in the document's `data/<table>.json`, with every change in `<table>.log.jsonl`.
- Open or create one with *WorkTreeDev: Docs: Open…* / *Docs: New…*, `wtd docs`, or by asking an agent
  (the `docs` skill).

`config.json` → `docs: { "enabled": true, "port": 8091, "dir": "docs" }`, all optional. If the port is
taken the next free one is used; `wtd docs url` prints it. Changing `enabled` or `port` takes a daemon
restart. Documents under `docs/` are git-ignored in this repo.

**Automation:** what the daemon does by itself. Switch each on or off in *Settings → Automation*, or with
`wtd automation set <name> on|off`.

| Name | Default | Does |
|---|---|---|
| `done-on-merge` | on | Marks a worktree done when its branch's PR is merged. Not if it is working, on hold, or has uncommitted changes or commits the PR doesn't have. Each PR counts once, so `agent wip` afterwards sticks. Needs `gh`. |
| `resume-after-limit` | **off** | Continues a Claude session a usage limit stopped, a minute or two after the reset. It uses your quota while you may be away. The row says when ("resumes 10:21pm"). Skipped if you typed in the session, it is waiting for an answer, or the account is still at its limit. To choose per Claude account, tick them in Settings or add `--account <name>`. |
| `daily-log` | on | Keeps the daily log. |
| `daily-log-summaries` | **off** | Has Claude (Haiku) sum up each finished day. One repo owner at a time, and only through the login set for that owner (`wtd account review-for`); owners without one are skipped. |

**Daily log:** what got done, by day, repo and task: your commits, PRs opened and merged, worktrees marked
PR-ready, in review or done, linked tickets, and lines you add. Read it with `wtd daylog`, or as a page
(`/daylog/` on the docs site, *Daily log* in the panel's … menu). `--owner <owner>` keeps work and personal
apart; `--owner none` is everything without an owner. It is stored in `.wtd/state/daylog/`. Worktrees inside
WSL are not read for commits by a Windows daemon.

**Agent messaging:** agents can see the rest of the fleet through the `wtd` MCP server
(`fleet_list`, `fleet_get`, `fleet_read_file`). They can also *propose* a message to another
worktree (`fleet_send`). Every message needs two approvals before delivery:

1. The sending agent asks you in its chat.
2. You **Approve / Edit / Deny** it: the "awaiting approval" status-bar item, the 💬 badge (with a count) on
   the sender's and the target's roster rows, and the notification all open the **Approvals** tab in the
   Changes panel, which shows each message in full, with Approve all / Deny all and a switch to every
   worktree's messages. **WorkTreeDev: Review Agent Messages** is the same as a quick pick. From your own
   terminal: `wtd messages ls`, `wtd messages approve <id…>|--all`, `wtd messages deny <id…>|--all`.
   Saying "approved" in the agent's chat doesn't release it.

A delegator and the worktrees nested under it (its own workers) message each other without asking, both
ways. The link is the daemon's own record of who started whom, not anything the sender claims. Those
messages are logged by the daemon and listed as "auto (family)" in the Approvals tab. Messages between
siblings, to another delegator or to its workers still wait for you.

Once approved, the message is typed into the target session after its current turn ends (right away if it's
idle). Messages to a worktree that's been archived or deleted expire.

**Status colours** show on the worktree folders in the Explorer and on the roster glyphs:
🔵 working · 🟡 your turn · 🟣 waiting on review · 🔹 PR ready · 🟢 done · 🔴 stopped.

## Commands

On Windows: `wtd help`. Each command below also works as a bare name through its shim.

| Command | Does |
|---|---|
| `agent <slug> <name> [--from <ref>] [--account <a>] [--issue-file <md>] [--no-claude] [ref…]` | Create or open a worktree and its session. A new name creates a new branch, off `--from` or the default branch. An archived name offers to restore it. `ref` tokens (`api@develop`) add read-only context. |
| `agent list [--repo <r>] [--status <s>] [--json]` · `agent show <slug> <name>` | Every worktree and what it's doing · one in detail: changes, ticket, plan and next step. |
| `agent tail <slug> <name> [n]` | The last `n` messages of that session's conversation, whichever account it ran on. |
| `agent send <slug> <name> <text…>\|--file <p>` | Type instructions into that session once its turn ends. Run by an agent, it needs your approval (see Agent messaging). |
| `wtd messages [ls] [--json]` · `approve <id…>\|--all` · `deny <id…>\|--all` | Agent messages awaiting your approval: list them, deliver them or drop them. Refuses to run from an agent's shell. |
| `agent <slug> <name> --detach --prompt <text>\|--prompt-file <p>` | Start one in the background with instructions. When an agent does it, VS Code tells you and offers to open it. |
| `agent fresh [<slug> <name>] [--account <a>]` | A new conversation in the same worktree, starting from its plan. |
| `agent stop <slug> <name>` · `agent rm <slug> <name> [--branch] [--force] [-y]` | End a session but keep the worktree · remove the worktree (and the branch with `--branch`). |
| `agent done` · `agent pr` · `agent ir` · `agent wip` | Run inside a worktree: mark it done, PR-ready, in review, or back to working. |
| `agent hold [<slug> <name>]` | Park a worktree: ends its session and lists it under Held. Opening it resumes. |
| `wtd archive --list` | Archived worktrees. `agent <slug> <name>` on one offers to reopen it. |
| `wtd board set <repo> project:<owner>/<n>` | Group the repo's worktrees in the sidebar by a GitHub project's Status columns (or `a,b,c` for your own). A folder of clones can have one for all of them. |
| `wtd account review-for <owner> <account>` | Review that owner's repos under one Claude login, whatever the `review` role is. |
| `wtd repo set-base <repo> <branch>` | Branch new worktrees start from and reviews compare with. |
| `wtd migrate scan` · `link <dir>` · `unlink <dir>` | Bring over another install's worktrees and history. See below. |
| `archive <slug> <name>` | Park a worktree under `worktrees/<slug>/archive/`. The branch and changes are kept. |
| `assistant` · `close` | Open the fleet assistant · end the session this terminal belongs to. |
| `review <slug> <name> [--main] [--base <ref>] [--model <m>] [--deep] [--account <a>]` · `wt-review` | A separate read-only reviewer (a review pass plus a skeptic pass) writes reports to `<wt>/.claude/reviews/<ts>/`. **You** start reviews; agents never do. If it hits a usage limit, it is rescheduled automatically. |
| `review --repo [<slug>[@<branch>] \| <slug> <name>] [--no-verify] [--model <m>] [--account <a>]` | Audit a whole repo instead of a diff: duplication, security, bugs. Without a name, the worktree you're in. A repo's reports go to `.wtd/state/repo-reviews/<slug>/`. |
| `term [<lines>\|all]` | What you last ran in this worktree's shell, for its agent to read. |
| `wtd reset-worktree [--yes]` | Empty a scratch worktree (`worktrees/scratch/<name>`). Lists what would go; `--yes` deletes it. Refuses anywhere else. |
| `wtd push` | Push this branch. To origin when you have write access; otherwise it forks origin under your account once (the `fork` remote, origin stays upstream) and pushes there. `/push`, `/pr`, `/ir` and `/done` push with it. |
| `wtd draft-pr [--dry-run]` | Open this branch's draft PR on GitHub from `pr-notes.md`, or update the open draft. From a fork it opens `you:branch` against origin, with maintainer edits allowed. |
| `ask <slug>[@<branch>] [question]` | Ask an expert about a repo. It is read-only, cites `file:line`, and won't guess. With no question it is interactive. |
| `ref add\|sync\|rm\|ls …` | Read-only reference checkouts under `refs/`. |
| `account ls\|add\|login\|rm\|use\|usage\|switch …` | Claude and Codex logins, role defaults, live usage, moving a session to another account. |
| `repo ls\|add\|rm\|fetch …` · `add-repo <slug> <url>` | Register and bare-clone repos (`repo add --new <slug>` creates a local-only repo). |
| `preview <file.html> [label]` | Stage an HTML mockup as a tab in the Changes panel. Markdown needs no command (see the Changes panel above). |
| `wtd docs new <slug> ["Title"] ["Description"]` · `ls` · `open [<slug>]` · `url [<slug>]` · `serve [port]` | Local documents: create · list · open in the browser (`--no-open` only prints the address) · print the address · serve them without the daemon. |
| `wtd daylog [today\|yesterday\|<date>\|week] [--owner <owner>] [--json]` · `wtd daylog add "<text>"` | What got done that day · add a line yourself (filed under the worktree you are in, or `--repo <slug>`). |
| `wtd automation [ls]` · `set <name> on\|off` | What the daemon does by itself. See Automation above. |
| `wtd preflight [<slug>/<name>]` | Run the repo's PR guardrails in a worktree. A pass is stamped on the commit, which `agent pr` requires. |
| `wtd identity ls\|set\|rm\|check\|detect\|strict …` | Git identities that must not mix ([above](#separate-git-identities)). |
| `wtd ticket link\|unlink\|sync\|show …` | Link a worktree to an issue or PR (URL, `owner/repo#N` or `#N`), and refresh `github-issue-spec.md`. `wtd ticket link-branch`, before the first push, creates the branch on GitHub linked to its issue. |
| `wtd custom ls\|effective <slug>\|new <kind> <name>\|disable\|enable <kind>/<name>\|apply …` · `wtd custom proposals\|accept\|reject <id>` | Presets: list layers, see what a repo gets, create a skill/agent/command/rule, disable an item, re-apply to open worktrees (layer flags `--repo <slug>`, `--platform <os>`) · review agents' proposals. |
| `wtd repo set-dir <folder>\|--clear` · `wtd repo set-guardrails <slug>\|* <json>` | The repos folder, and guardrails for one repo or the defaults (`*`). |
| `tokens` | Token usage and estimated cost per worktree. |
| `ship [out]` | Package the toolkit (no secrets, worktrees or repos) for another machine. |
| `wtd tui [<slug>/<name> \| --new]` | The fleet in a terminal, no editor needed: roster, the selected worktree's live session (the daemon-hosted one; started if needed), and its Changes — branch commits and working changes with inline or side-by-side diffs. `Ctrl+]`/`F12` leaves a session; `d` changes, `n` new, `x` stop, `v` diff layout. |
| `wtd changes <slug>/<name> [working\|<sha>]` | A worktree's commits, or one diff, as JSON (files → hunks → numbered lines). |
| `wtd new [<slug>] [--in terminal\|zed]` | New Session in the console: pick a repo, name the branch, and the session starts there (or the worktree opens in Zed). |
| `wtd open <slug>/<name> [--in vscode\|zed\|terminal]` · `wtd frontend [vscode\|zed\|terminal]` | Show a session in VS Code, Zed or a terminal (`wtd tui` in a Windows Terminal tab when available) · show or set the default. Zed opens the worktree with a `WorkTreeDev: session` task in `.zed/tasks.json`; press `alt-shift-w` to run it — `wtd tui` on that worktree, with its session and diffs — in Zed's terminal (Zed has no run-on-open). |
| `wtd peer ls\|detect\|add\|rm\|on\|off\|test\|retry\|restart\|update\|accounts` | Another WorkTreeDev on this machine, managed from here (above). `wtd bridge` is the pipe it is reached through. |
| `wtd daemon start\|stop\|restart\|status` · `wtd tray` · `wtd ls` | Daemon control, tray icon, and a fleet listing. |

**In-session skills:**

- `/begin`: read the ticket and the repo's docs, raise conflicts, write the plan
- `/approve`: implement the whole plan without pausing or committing
- `/spawn`: start another worktree with its own agent, or check on the others
- `/term`: read what you ran in the session's shell
- `/repo-review`: audit the whole repo and triage the findings
- `/reset-worktree`: empty a scratch worktree
- `/pr`: commit, merge in the base branch, run the guardrails, push, mark PR-ready and write `pr-notes.md`
- `/done`: mark done and push
- `/wt-review`: review the worktree and triage the findings
- `/docs`: write a document, proposal, report or tracker on the local docs site
- `/close`
- `/push`: push, to your fork when you can't push to origin
- `/blueprint`: plan
- `/preview`: text to read or copy out, as a tab in the Changes panel

## Conventions every session gets

Each worktree's `CLAUDE.md` is seeded with the team's working rules:

- start by writing an **active plan** (`.claude/plans/active-plan.md`), the session's source of
  truth
- read the relevant `docs/` first
- never hand-edit generated files
- count the whole repo before calling something "standard"
- keep PR notes terse

No AI attribution is added to commits or PRs: a `commit-msg` hook strips it.

Subagents of a Claude session run on Sonnet, while the session itself keeps its own model. Set
`AGENT_SUBAGENT_MODEL` to use another model, or to `inherit` (or empty) to let Claude choose again. It
overrides a subagent's own `model:` and any model the session asks for; only forks, and skills set to
inherit, still use the session's model. Needs Claude Code 2.1.257 or later. Codex sessions aren't affected.

## Session continuity

Each worktree has a durable session id (`.wtd/state/session-ids/`). Reopening a worktree resumes
the same Claude conversation (`claude --resume`), even after a reboot. Codex sessions reopen with
`codex resume --last`. On Windows, a session also keeps running across VS Code window reloads while
the daemon is up, and reopening the row re-attaches to it.

## Claude Desktop app

You can also work in the Claude Desktop app's **Code** tab instead of a terminal session:

1. Create the worktree with `agent <slug> <name> --no-claude`.
2. Open it in Desktop with `claude --desktop`.

The session picks up the worktree's `CLAUDE.md`, skills, customizations, status hooks and fleet MCP
tools. It uses the default account only. Setup, moving sessions between the terminal and Desktop,
and the gaps: [docs/claude-desktop.md](docs/claude-desktop.md).

## How it's built

- **`wtd.exe`** (Rust): one daemon per user, reached over the named pipe `\\.\pipe\wtd-<user>`. It
  provides:
  - the status machine, fed by Claude and Codex hooks (`wtd hook <event>`)
  - git state, driven by file watchers
  - usage polling and metrics
  - ConPTY session hosting inside kill-on-close Job Objects
  - the store for groups, messages and scheduled jobs (`.wtd/state/store.json`)
  - the MCP server
  - the CLI
- **The VS Code extension** (`.wtd/templates/vscode-claude-status`) provides:
  - the fleet panel (a webview) and the Settings page
  - the New Session quick pick
  - the Worktree Changes tree and its diff content provider
  - folder decorations

  It renders what the daemon pushes and calls `wtd.exe` for actions; it does no polling of its
  own.

  `install.sh` builds it from source with `build-vsix.py` (stdlib Python, no vsce/npm) and installs
  the result. The version is derived from `package.json` plus the number of commits that touched the
  folder, so it changes with every source change. **Don't bump `package.json` or commit a `.vsix`**
  (it's gitignored); to try a change, re-run `install.sh` or `python build-vsix.py` and reload.
- **Claude Code / Codex:** run interactively in each session, and headless for review, skeptic and
  ask. Status hooks come from `~/.claude/settings.json` (and the account's `CODEX_HOME/hooks.json`),
  skills from `.wtd/templates/.claude/skills`, and subagent definitions for the reviewer, skeptic
  and expert.
- **Linux / WSL / macOS:** bash and tmux (`.wtd/scripts`, `.wtd/hooks`), with delta-rendered diff
  and commit panes.

Design notes and rationale: [docs/design/v2-windows-daemon.md](docs/design/v2-windows-daemon.md).

> **Repo-agnostic.** WorkTreeDev orchestrates worktrees, sessions and agents. It makes no
> assumptions about a repo's language or stack, so build, test and deploy steps belong in each
> repo's own tooling and its seeded `CLAUDE.md`.
