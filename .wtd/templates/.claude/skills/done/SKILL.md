---
name: done
description: >
  Mark this worktree DONE (green), push its committed work and write pr-notes.md. Use ONLY when the user
  invokes /done or tells you to mark it done. That is the user's decision: "looks good", passing tests or
  your own judgment aren't enough. When you think the work is finished, say so and stop.
allowed-tools: Read, Grep, Glob, Bash, Write
---

# Wrap up a finished worktree

**Only the user decides this.** If they didn't ask for it in their current message, stop: tell them you think
the branch is finished, and that `/done` marks it.

Run these steps **in order**. Do them for real — actually call the tools; never just say you did.

## 1. Mark the worktree done
Run this as a Bash command:
```
agent done
```
It prints `marked <name> as 'done'` and flips the Explorer folder and its sidebar row to green (sticky).
If it doesn't print that line, it didn't work — fix it before continuing. Do not claim the worktree
is green unless you ran this and saw the output.

## 2. Push committed work
Push the branch's already-committed commits (to origin, or to your fork when you can't push to origin):
```
wtd push
```
This pushes **only what's already committed** — it does NOT commit or stage anything. If the tree has
uncommitted changes, leave them (mention it in the report); don't commit on the user's behalf unless
they asked. If there's nothing to push ("Everything up-to-date") that's fine. If the push fails
(e.g. no remote, rejected/non-fast-forward), report the error and continue — don't force-push.

## 3. Write the PR message to `pr-notes.md`
Write (overwrite) `pr-notes.md` in the **worktree root** (`git rev-parse --show-toplevel`), from the ACTUAL
changes (`<base>` is the branch this one merges into): `git log origin/<base>..HEAD` and `git diff origin/<base>...HEAD`.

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
`pr-notes.md` is git-ignored: a scratch file for the PR body. If it already describes this branch, only update it.

## 4. Report
Tell the user: whether the push succeeded (and the branch pushed to, e.g. `origin/<branch>`, or
"nothing to push" / any error + leftover uncommitted changes), the **absolute** path to `pr-notes.md`
(absolute so it's clickable), and a one-line summary. Done.
