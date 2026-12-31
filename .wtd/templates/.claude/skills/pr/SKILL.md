---
name: pr
description: >
  Mark a worktree PR-ready and write its PR message. Use when the user is ready to open a pull
  request for this worktree's work, says "/pr", "pr notes", "ready for PR", or "write the PR".
  Commits uncommitted work, merges in the branch it targets, runs the repo's PR guardrails
  (`wtd preflight`), pushes (to origin, or your fork), marks the worktree `pr` (light-blue 🔹 — sorts just below
  working, above done) by running `agent pr`, then writes a concise PR message to pr-notes.md in the
  worktree root. Does NOT open the pull request, mark the worktree done (that's /done) or run a review
  (only the user runs `wt-review`).
allowed-tools: Read, Grep, Glob, Bash, Write
---

# Mark a worktree PR-ready

`/pr` is the **PR-ready milestone** — distinct from `/done`. It flips the worktree to the light-blue
`pr` status (one step below working, above the green done worktrees) and produces the PR message,
without claiming the work is fully finished. Run the steps **in order**, for real — actually call the
tools; never just say you did.

**You never open the pull request.** That is the user's step. Only if they ask for a draft PR in their
current message: after step 6, run `wtd draft-pr` (`--dry-run` shows it first). It opens the draft from
`pr-notes.md`, or updates the open one.

## 1. Commit what's uncommitted
Asking for `/pr` is asking for this: don't stop because the tree isn't clean. Look at `git status --short` and
the diff, stage this branch's work, new files included, and commit it. Use a Conventional Commits subject
(`feat(pm): …`) that names the actual change; use separate commits only for clearly separate changes. Leave out
secrets, scratch files and anything that isn't part of this work, and say so in the report.

## 2. Merge in the base branch
```
git fetch origin && git merge origin/<base> --no-edit
```
`<base>` is the branch this one merges into (`agent show <repo> <name>` prints it). Never rebase pushed
commits. Resolve conflicts from both sides' intent, and ask about any you aren't sure of. If the merge brought
anything in, re-run the tests for what this branch changes.

## 3. Run the PR guardrails
```
wtd preflight
```
It runs this repo's configured checks (Settings → PR guardrails: build/test commands, a clean tree)
and stamps the commit when they pass. "no guardrails enabled" means there's nothing to check — carry
on. If it **fails**, stop here: report what failed and fix it (or ask the user), commit, and run it
again. Never work around it — `agent pr` re-checks and refuses an unverified commit anyway.

## 4. Push
A PR needs the commits on the remote:
```
wtd push
```
It pushes to origin when you have write access. Otherwise it forks origin under your account once (the
`fork` remote; origin stays upstream) and pushes there, and `wtd draft-pr` then opens the PR from the fork.
"Everything up-to-date" is fine. If the push fails (no remote, rejected/non-fast-forward, or a
guardrail blocking that branch), report the error and continue — never force-push.

## 5. Mark the worktree PR-ready
```
agent pr
```
It prints `marked <name> as 'pr'` and flips the Explorer folder + roster glyph to light-blue 🔹
(sticky: survives Stop/SessionEnd; a real source edit or `agent wip` reverts it to working). If it
refuses with a `guardrails:` message (unverified commit, uncommitted changes, unpushed commits), do
what it says — don't mark the worktree any other way.

## 6. Write the PR message to `pr-notes.md`
Write (overwrite) `pr-notes.md` in the **worktree root** (`git rev-parse --show-toplevel`), from the ACTUAL
changes: `git log origin/<base>..HEAD` and `git diff origin/<base>...HEAD`.

Write it for someone who hasn't read the code, and keep it to a handful of lines:
- `## <type>: <description>`: a **Conventional Commits** title. It becomes the squash-merge subject and the
  draft PR's title. Take `<type>` from the branch prefix (`docs/…` → `docs:`, `fix/…` → `fix:`), and add a
  `(scope)` when it helps.
- One or two plain sentences: what changes and why. Say so if it's tests only, or changes no behaviour.
- A short bullet list, one plain sentence per change. Name an identifier only when it is the point.
- `### Out of scope` and `### Notes` only if there's something to say. More `###` headings only when there's a
  lot to group; never `#`.
- **No bare `<…>`**: GitHub reads it as an HTML tag and the text disappears. Put it in backticks or use the
  real value.

No filler, praise, restating the diff, AI attribution or session links.
`pr-notes.md` is git-ignored: a scratch file for the PR body, with its own tab in the Changes panel.

If the repo has a `CONTRIBUTING.md` or a PR template (`.github/pull_request_template.md`,
`.github/PULL_REQUEST_TEMPLATE/`, `docs/`), read it and follow it: its sections, issue reference format,
changelog entry, DCO sign-off (`git commit -s`). Its rules win over the format above.

## 7. Report
Tell the user: whether the push succeeded (and where, as `wtd push` printed it, or
"nothing to push" / any error), what was committed and merged in, anything left uncommitted, anything the contributing guide needs done
by hand (sign a CLA, sign off existing commits), the **absolute** path to `pr-notes.md`
(absolute so it's clickable), and a one-line summary. The worktree now shows light-blue `pr`. Done.
